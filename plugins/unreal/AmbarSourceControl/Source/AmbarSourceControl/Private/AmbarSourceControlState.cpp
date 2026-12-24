// Copyright (c) Ambar contributors. MIT License.

#include "AmbarSourceControlState.h"

#include "AmbarSourceControlRevision.h"
#include "AmbarSourceControlUtils.h"
#include "RevisionControlStyle/RevisionControlStyle.h"
#include "Textures/SlateIcon.h"

#define LOCTEXT_NAMESPACE "AmbarSourceControl.State"

int32 FAmbarSourceControlState::GetHistorySize() const
{
	return History.Num();
}

TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> FAmbarSourceControlState::GetHistoryItem(int32 HistoryIndex) const
{
	return History.IsValidIndex(HistoryIndex) ? TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe>(History[HistoryIndex]) : nullptr;
}

TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> FAmbarSourceControlState::FindHistoryRevision(int32 RevisionNumber) const
{
	for (const FAmbarSourceControlRevisionRef& Revision : History)
	{
		if (Revision->GetRevisionNumber() == RevisionNumber)
		{
			return Revision;
		}
	}
	return nullptr;
}

TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> FAmbarSourceControlState::FindHistoryRevision(const FString& InRevision) const
{
	for (const FAmbarSourceControlRevisionRef& Revision : History)
	{
		if (Revision->GetRevision() == InRevision)
		{
			return Revision;
		}
	}
	return nullptr;
}

TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> FAmbarSourceControlState::GetCurrentRevision() const
{
	// The revision this workspace has, i.e. the newest change not after HaveRev.
	for (const FAmbarSourceControlRevisionRef& Revision : History)
	{
		if (Revision->GetRevisionNumber() <= Info.HaveRev)
		{
			return Revision;
		}
	}
	return nullptr;
}

bool FAmbarSourceControlState::HasLocalChange() const
{
	switch (Info.State)
	{
	case EAmbarFileState::Added:
	case EAmbarFileState::Modified:
	case EAmbarFileState::Deleted:
	case EAmbarFileState::Moved:
	case EAmbarFileState::Conflict:
		return true;
	default:
		return false;
	}
}

FSlateIcon FAmbarSourceControlState::GetIcon() const
{
	const FName Style = FRevisionControlStyleManager::GetStyleSetName();
	if (IsConflicted())
	{
		return FSlateIcon(Style, "RevisionControl.Conflicted");
	}
	if (IsCheckedOutOther())
	{
		return FSlateIcon(Style, "RevisionControl.CheckedOutByOtherUser", NAME_None, "RevisionControl.CheckedOutByOtherUserBadge");
	}
	if (IsSourceControlled() && !IsCurrent())
	{
		return FSlateIcon(Style, "RevisionControl.NotAtHeadRevision");
	}
	if (IsAdded())
	{
		return FSlateIcon(Style, "RevisionControl.OpenForAdd");
	}
	if (IsDeleted())
	{
		return FSlateIcon(Style, "RevisionControl.MarkedForDelete");
	}
	if (IsCheckedOut())
	{
		return FSlateIcon(Style, "RevisionControl.CheckedOut");
	}
	if (IsModified())
	{
		return FSlateIcon(Style, "RevisionControl.ModifiedLocally");
	}
	return FSlateIcon();
}

FText FAmbarSourceControlState::GetDisplayName() const
{
	if (IsUnknown())
	{
		return LOCTEXT("Unknown", "Unknown");
	}
	if (IsIgnored())
	{
		return LOCTEXT("Ignored", "Ignored");
	}
	if (IsConflicted())
	{
		return LOCTEXT("Conflicted", "Conflicted");
	}
	if (IsCheckedOutOther())
	{
		return FText::Format(LOCTEXT("CheckedOutOther", "Checked out by {0}"), FText::FromString(AmbarText::LockHolder(Info.Lock.GetValue())));
	}
	if (IsSourceControlled() && !IsCurrent())
	{
		return Info.bHeadDeleted ? LOCTEXT("DeletedOnServer", "Deleted on the server") : LOCTEXT("NotCurrent", "Not at head revision");
	}
	switch (Info.State)
	{
	case EAmbarFileState::Added:
		return LOCTEXT("Added", "Added");
	case EAmbarFileState::Moved:
		return LOCTEXT("Moved", "Moved");
	case EAmbarFileState::Deleted:
		return LOCTEXT("Deleted", "Deleted");
	case EAmbarFileState::Modified:
		if (HasMyLock() || !Info.bLockable)
		{
			return LOCTEXT("CheckedOutModified", "Checked out (modified)");
		}
		return LOCTEXT("ModifiedNotCheckedOut", "Modified, not checked out");
	case EAmbarFileState::Missing:
		return Info.bTracked ? LOCTEXT("MissingTracked", "Missing") : LOCTEXT("NotControlled", "Not in revision control");
	default:
		break;
	}
	if (HasMyLock())
	{
		return LOCTEXT("CheckedOut", "Checked out");
	}
	return LOCTEXT("UpToDate", "Up to date");
}

FText FAmbarSourceControlState::GetDisplayTooltip() const
{
	if (IsUnknown())
	{
		return LOCTEXT("UnknownTip", "Ambar has not reported on this file. It may be outside the Ambar workspace.");
	}
	if (IsIgnored())
	{
		return LOCTEXT("IgnoredTip", "Ignored by .ambarignore: Ambar does not version this file.");
	}
	if (IsConflicted())
	{
		return LOCTEXT("ConflictedTip", "Changed both here and on the server. Resolve it (keep yours or take theirs) before submitting.");
	}
	if (IsCheckedOutOther())
	{
		const FText Who = FText::FromString(AmbarText::LockHolder(Info.Lock.GetValue()));
		if (HasLocalChange())
		{
			return FText::Format(LOCTEXT("CheckedOutOtherChangedTip", "Locked by {0}, but you changed it here. Your change cannot be submitted while they hold the lock; revert it or ask them to release the lock."), Who);
		}
		return FText::Format(LOCTEXT("CheckedOutOtherTip", "Locked by {0}. You can check it out when they submit or revert."), Who);
	}
	if (IsSourceControlled() && !IsCurrent())
	{
		if (Info.bHeadDeleted)
		{
			return LOCTEXT("DeletedOnServerTip", "Someone deleted this file on the server. Sync to apply the deletion.");
		}
		return FText::Format(LOCTEXT("NotCurrentTip", "A newer revision exists on the server (change {0}; you have {1}). Sync to get it."),
			FText::AsNumber(Info.HeadRev), FText::AsNumber(Info.HaveRev));
	}
	switch (Info.State)
	{
	case EAmbarFileState::Added:
		return LOCTEXT("AddedTip", "New file. Ambar adds it on the next submit; there is no separate add step.");
	case EAmbarFileState::Moved:
		return FText::Format(LOCTEXT("MovedTip", "Moved from {0}. The move is submitted with its history."), FText::FromString(Info.MovedFrom));
	case EAmbarFileState::Deleted:
		return LOCTEXT("DeletedTip", "Deleted here. The deletion is submitted on the next submit.");
	case EAmbarFileState::Modified:
		if (HasMyLock())
		{
			return LOCTEXT("CheckedOutModifiedTip", "Checked out by you (you hold the lock) and modified.");
		}
		if (!Info.bLockable)
		{
			return LOCTEXT("TextModifiedTip", "Modified. Text files need no checkout: they are merged on sync.");
		}
		return LOCTEXT("ModifiedNotCheckedOutTip", "Changed without checking it out. Nobody holds the lock, so you can still submit it, but check it out to stop others editing it at the same time.");
	case EAmbarFileState::Missing:
		return Info.bTracked ? LOCTEXT("MissingTrackedTip", "Tracked, but the file is not on disk.") : LOCTEXT("NotControlledTip", "This file is not in revision control yet. Save it and Ambar adds it automatically.");
	default:
		break;
	}
	if (HasMyLock())
	{
		return LOCTEXT("CheckedOutTip", "Checked out by you: you hold the lock, nobody else can submit it.");
	}
	if (Info.bLockable)
	{
		return FText::Format(LOCTEXT("UpToDateLockableTip", "At the latest revision (change {0}). Check it out to edit it."), FText::AsNumber(Info.HaveRev));
	}
	return LOCTEXT("UpToDateTextTip", "At the latest revision. Text files are always editable.");
}

const FString& FAmbarSourceControlState::GetFilename() const
{
	return Filename;
}

const FDateTime& FAmbarSourceControlState::GetTimeStamp() const
{
	return TimeStamp;
}

bool FAmbarSourceControlState::CanCheckIn() const
{
	if (IsConflicted() || HasOtherLock())
	{
		return false;
	}
	return HasMyLock() || HasLocalChange();
}

bool FAmbarSourceControlState::CanCheckout() const
{
	// Ambar's checkout is a lock, which only binary (lockable) files take. `edit` syncs an unmodified
	// file that is behind first, so being behind is fine unless there are local changes.
	if (!Info.bLockable || !Info.bTracked || Info.Lock.IsSet() || Info.bHeadDeleted)
	{
		return false;
	}
	if (Info.State == EAmbarFileState::Unchanged)
	{
		return true;
	}
	return Info.State == EAmbarFileState::Modified && IsCurrent();
}

bool FAmbarSourceControlState::IsCheckedOut() const
{
	if (HasMyLock())
	{
		return true;
	}
	// Text files are never locked: a modified one is as good as checked out.
	return !Info.bLockable && Info.bTracked && (Info.State == EAmbarFileState::Modified || Info.State == EAmbarFileState::Conflict);
}

bool FAmbarSourceControlState::IsCheckedOutOther(FString* Who) const
{
	if (!HasOtherLock())
	{
		return false;
	}
	if (Who)
	{
		*Who = AmbarText::LockHolder(Info.Lock.GetValue());
	}
	return true;
}

bool FAmbarSourceControlState::IsCurrent() const
{
	if (!Info.bTracked || Info.HeadRev <= 0)
	{
		// New here, or offline: nothing newer is known.
		return !Info.bHeadDeleted;
	}
	return !Info.bHeadDeleted && Info.HaveRev >= Info.HeadRev;
}

bool FAmbarSourceControlState::IsSourceControlled() const
{
	switch (Info.State)
	{
	case EAmbarFileState::Unknown:
	case EAmbarFileState::Ignored:
		return false;
	case EAmbarFileState::Missing:
		return Info.bTracked;
	default:
		return true;
	}
}

bool FAmbarSourceControlState::IsAdded() const
{
	return Info.State == EAmbarFileState::Added || Info.State == EAmbarFileState::Moved;
}

bool FAmbarSourceControlState::IsDeleted() const
{
	return Info.State == EAmbarFileState::Deleted;
}

bool FAmbarSourceControlState::IsIgnored() const
{
	return Info.State == EAmbarFileState::Ignored;
}

bool FAmbarSourceControlState::CanEdit() const
{
	if (HasOtherLock())
	{
		return false;
	}
	return !Info.bLockable || HasMyLock() || IsAdded() || !Info.bTracked;
}

bool FAmbarSourceControlState::CanDelete() const
{
	return Info.bTracked && !IsDeleted() && !HasOtherLock() && IsCurrent();
}

bool FAmbarSourceControlState::IsUnknown() const
{
	return Info.State == EAmbarFileState::Unknown;
}

bool FAmbarSourceControlState::IsModified() const
{
	return HasLocalChange();
}

bool FAmbarSourceControlState::CanAdd() const
{
	// Ambar adds new files by itself; this only covers a file the editor is about to create.
	return Info.State == EAmbarFileState::Missing && !Info.bTracked;
}

bool FAmbarSourceControlState::IsConflicted() const
{
	return Info.State == EAmbarFileState::Conflict;
}

bool FAmbarSourceControlState::CanRevert() const
{
	return HasMyLock() || HasLocalChange();
}

#undef LOCTEXT_NAMESPACE
