// Copyright (c) Ambar contributors. MIT License.

#pragma once

#include "CoreMinimal.h"
#include "AmbarCli.h"
#include "ISourceControlState.h"
#include "ISourceControlRevision.h"

typedef TSharedRef<class FAmbarSourceControlRevision, ESPMode::ThreadSafe> FAmbarSourceControlRevisionRef;

/**
 * What the editor knows about one file. Owned by the provider's cache and only changed on the game thread.
 *
 * Ambar's model in editor terms: a lockable file is "checked out" when this workspace holds its lock; a
 * text (non-lockable) file is always editable and counts as checked out as soon as it is modified. New
 * files are added automatically, so they show as "open for add" without a Mark For Add step.
 */
class FAmbarSourceControlState : public ISourceControlState
{
public:
	explicit FAmbarSourceControlState(const FString& InFilename)
		: Filename(InFilename)
	{
		Info.Filename = InFilename;
	}

	FAmbarFileStatus Info;
	TArray<FAmbarSourceControlRevisionRef> History;
	FDateTime TimeStamp = FDateTime(0);

	// ISourceControlState
	virtual int32 GetHistorySize() const override;
	virtual TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> GetHistoryItem(int32 HistoryIndex) const override;
	virtual TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> FindHistoryRevision(int32 RevisionNumber) const override;
	virtual TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> FindHistoryRevision(const FString& InRevision) const override;
	virtual TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> GetCurrentRevision() const override;
	virtual FSlateIcon GetIcon() const override;
	virtual FText GetDisplayName() const override;
	virtual FText GetDisplayTooltip() const override;
	virtual const FString& GetFilename() const override;
	virtual const FDateTime& GetTimeStamp() const override;
	virtual bool CanCheckIn() const override;
	virtual bool CanCheckout() const override;
	virtual bool IsCheckedOut() const override;
	virtual bool IsCheckedOutOther(FString* Who = nullptr) const override;
	virtual bool IsCheckedOutInOtherBranch(const FString& CurrentBranch = FString()) const override { return false; }
	virtual bool IsModifiedInOtherBranch(const FString& CurrentBranch = FString()) const override { return false; }
	virtual bool IsCheckedOutOrModifiedInOtherBranch(const FString& CurrentBranch = FString()) const override { return false; }
	virtual TArray<FString> GetCheckedOutBranches() const override { return TArray<FString>(); }
	virtual FString GetOtherUserBranchCheckedOuts() const override { return FString(); }
	virtual bool GetOtherBranchHeadModification(FString& HeadBranchOut, FString& ActionOut, int32& HeadChangeListOut) const override { return false; }
	virtual bool IsCurrent() const override;
	virtual bool IsSourceControlled() const override;
	virtual bool IsAdded() const override;
	virtual bool IsDeleted() const override;
	virtual bool IsIgnored() const override;
	virtual bool CanEdit() const override;
	virtual bool CanDelete() const override;
	virtual bool IsUnknown() const override;
	virtual bool IsModified() const override;
	virtual bool CanAdd() const override;
	virtual bool IsConflicted() const override;
	virtual bool CanRevert() const override;

private:
	bool HasMyLock() const { return Info.Lock.IsSet() && Info.Lock->bMine; }
	bool HasOtherLock() const { return Info.Lock.IsSet() && !Info.Lock->bMine; }
	bool HasLocalChange() const;

	FString Filename;
};

typedef TSharedRef<FAmbarSourceControlState, ESPMode::ThreadSafe> FAmbarSourceControlStateRef;
