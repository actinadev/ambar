// Copyright (c) Ambar contributors. MIT License.

#include "AmbarSourceControlCommand.h"

#include "Dom/JsonObject.h"
#include "Dom/JsonValue.h"
#include "HAL/FileManager.h"
#include "Misc/Paths.h"

#define LOCTEXT_NAMESPACE "AmbarSourceControl"

namespace
{
	/** Paths per CLI call; the list goes through a file, so this only bounds memory and latency. */
	constexpr int32 MaxPathsPerCall = 4000;

	TArray<FString> StringArray(const TSharedPtr<FJsonObject>& Object, const TCHAR* Key)
	{
		TArray<FString> Out;
		const TArray<TSharedPtr<FJsonValue>>* Values = nullptr;
		if (Object.IsValid() && Object->TryGetArrayField(Key, Values) && Values)
		{
			for (const TSharedPtr<FJsonValue>& Value : *Values)
			{
				FString String;
				if (Value.IsValid() && Value->TryGetString(String))
				{
					Out.Add(String);
				}
			}
		}
		return Out;
	}

	TArray<FAmbarPathProblem> Problems(const TSharedPtr<FJsonObject>& Object, const TCHAR* Key)
	{
		TArray<FAmbarPathProblem> Out;
		const TArray<TSharedPtr<FJsonValue>>* Values = nullptr;
		if (Object.IsValid() && Object->TryGetArrayField(Key, Values) && Values)
		{
			for (const TSharedPtr<FJsonValue>& Value : *Values)
			{
				const TSharedPtr<FJsonObject> Problem = Value.IsValid() ? Value->AsObject() : nullptr;
				if (Problem.IsValid())
				{
					FAmbarPathProblem Parsed;
					Problem->TryGetStringField(TEXT("path"), Parsed.Path);
					Problem->TryGetStringField(TEXT("code"), Parsed.Code);
					Problem->TryGetStringField(TEXT("message"), Parsed.Message);
					Out.Add(Parsed);
				}
			}
		}
		return Out;
	}

	int64 Number(const TSharedPtr<FJsonObject>& Object, const TCHAR* Key)
	{
		double Value = 0;
		if (Object.IsValid())
		{
			Object->TryGetNumberField(Key, Value);
		}
		return static_cast<int64>(Value);
	}
}

FAmbarSourceControlCommand::FAmbarSourceControlCommand(const FSourceControlOperationRef& InOperation, const FAmbarContext& InContext, const TArray<FString>& InFiles,
	EConcurrency::Type InConcurrency, const FSourceControlOperationComplete& InDelegate)
	: Operation(InOperation)
	, Context(InContext)
	, Files(InFiles)
	, Concurrency(InConcurrency)
	, Delegate(InDelegate)
{
}

void FAmbarSourceControlCommand::DoThreadedWork()
{
	Run();
}

void FAmbarSourceControlCommand::Abandon()
{
	ErrorMessages.Add(LOCTEXT("Abandoned", "The operation was abandoned."));
	bSucceeded = false;
	bDone = true;
}

void FAmbarSourceControlCommand::Run()
{
	const FName Name = Operation->GetName();
	if (Name == "Connect")
	{
		bSucceeded = RunConnect();
	}
	else if (Name == "UpdateStatus")
	{
		bSucceeded = RunUpdateStatus();
	}
	else if (Name == "CheckOut")
	{
		bSucceeded = RunCheckOut();
	}
	else if (Name == "CheckIn")
	{
		bSucceeded = RunCheckIn();
	}
	else if (Name == "MarkForAdd")
	{
		bSucceeded = RunMarkForAdd();
	}
	else if (Name == "Delete")
	{
		bSucceeded = RunDelete();
	}
	else if (Name == "Revert")
	{
		bSucceeded = RunRevert();
	}
	else if (Name == "Sync")
	{
		bSucceeded = RunSync();
	}
	else if (Name == "Resolve")
	{
		bSucceeded = RunResolve();
	}
	else if (Name == "Copy")
	{
		// Ambar notices moves and copies by itself (same content, new path): nothing to record.
		bSucceeded = Files.Num() == 0 || Refresh(Files);
	}
	else
	{
		ErrorMessages.Add(FText::Format(LOCTEXT("Unsupported", "Ambar does not support the operation {0}."), FText::FromName(Name)));
		bSucceeded = false;
	}
	bDone = true;
}

// ───────────────────────────── operations ─────────────────────────────

bool FAmbarSourceControlCommand::RunConnect()
{
	if (!FullStatus())
	{
		return false;
	}
	if (Workspace.IsSet() && !Workspace->bOnline)
	{
		InfoMessages.Add(LOCTEXT("Offline", "The Ambar server is not reachable right now. You can keep working; checkout, sync and submit need the server."));
	}
	return true;
}

bool FAmbarSourceControlCommand::RunUpdateStatus()
{
	bool bOk = Files.Num() == 0 ? FullStatus() : Refresh(Files);
	if (bOk && bUpdateHistory)
	{
		for (const FString& File : Files)
		{
			if (!IsDirectory(File))
			{
				History(File);
			}
		}
	}
	return bOk;
}

bool FAmbarSourceControlCommand::RunCheckOut()
{
	FAmbarCliResult Result;
	const bool bCalled = Call({ TEXT("edit") }, Files, Result);
	bool bOk = bCalled;
	if (bCalled)
	{
		const TSharedPtr<FJsonObject> Report = Result.DataObject();
		const TArray<FAmbarPathProblem> Denied = Problems(Report, TEXT("denied"));
		AddProblems(Denied);
		bOk = Denied.Num() == 0;
		const TArray<FString> Synced = StringArray(Report, TEXT("synced"));
		if (Synced.Num() > 0)
		{
			InfoMessages.Add(FText::Format(LOCTEXT("SyncedBeforeCheckout", "Updated {0} file(s) to the latest revision before checking out."), FText::AsNumber(Synced.Num())));
		}
	}
	Refresh(Files);
	return bOk;
}

bool FAmbarSourceControlCommand::RunCheckIn()
{
	FString Message = CheckInMessage.TrimStartAndEnd();
	if (Message.IsEmpty())
	{
		Message = TEXT("Submitted from Unreal Editor");
	}
	FAmbarCliResult Result;
	const bool bOk = Call({ TEXT("submit"), TEXT("-m"), Message }, Files, Result);
	if (bOk)
	{
		const TSharedPtr<FJsonObject> Report = Result.DataObject();
		const int64 Change = Number(Report, TEXT("change"));
		const int64 Count = Number(Report, TEXT("files"));
		SuccessMessage = FText::Format(LOCTEXT("Submitted", "Submitted change {0} ({1} file(s))."), FText::AsNumber(Change), FText::AsNumber(Count));
		InfoMessages.Add(SuccessMessage);
	}
	Refresh(Files);
	return bOk;
}

bool FAmbarSourceControlCommand::RunMarkForAdd()
{
	// There is no add step in Ambar: new files are picked up by the next submit. Report their state.
	if (!FileInfos(Files))
	{
		return false;
	}
	bool bOk = true;
	for (const FAmbarFileStatus& Status : Statuses)
	{
		if (Status.State == EAmbarFileState::Ignored)
		{
			ErrorMessages.Add(FText::Format(LOCTEXT("AddIgnored", "{0} is ignored by .ambarignore, so it cannot be added."), FText::FromString(Status.Filename)));
			bOk = false;
		}
	}
	return bOk;
}

bool FAmbarSourceControlCommand::RunDelete()
{
	if (!FileInfos(Files))
	{
		return false;
	}
	// A lockable file is locked first, so nobody else edits what is being deleted.
	TArray<FString> NeedLock;
	TSet<FString> Refused;
	for (const FAmbarFileStatus& Status : Statuses)
	{
		if (Status.Lock.IsSet() && !Status.Lock->bMine)
		{
			Refused.Add(Status.Filename);
			ErrorMessages.Add(FText::Format(LOCTEXT("DeleteLocked", "{0} is checked out by {1}; it cannot be deleted."), FText::FromString(Status.Filename), FText::FromString(Status.Lock->User)));
		}
		else if (Status.bLockable && Status.bTracked && !Status.Lock.IsSet())
		{
			NeedLock.Add(Status.Filename);
		}
	}
	if (NeedLock.Num() > 0)
	{
		FAmbarCliResult Result;
		if (!Call({ TEXT("edit") }, NeedLock, Result))
		{
			Refused.Append(NeedLock);
		}
		else
		{
			for (const FAmbarPathProblem& Problem : Problems(Result.DataObject(), TEXT("denied")))
			{
				Refused.Add(AmbarCli::NormalizePath(Context.Root / Problem.Path));
				AddProblems({ Problem });
			}
		}
	}
	Statuses.Reset();

	for (const FString& File : Files)
	{
		if (!Refused.Contains(File) && FPaths::FileExists(File))
		{
			if (!IFileManager::Get().Delete(*File, false, true, true))
			{
				ErrorMessages.Add(FText::Format(LOCTEXT("DeleteFailed", "Could not delete {0}; is it open in another program?"), FText::FromString(File)));
				Refused.Add(File);
			}
		}
	}
	FileInfos(Files);
	return Refused.Num() == 0;
}

bool FAmbarSourceControlCommand::RunRevert()
{
	if (bSoftRevert)
	{
		// Keep the bytes, give up the checkout: that is `unlock`.
		FAmbarCliResult Result;
		const bool bOk = Call({ TEXT("unlock") }, Files, Result);
		if (bOk)
		{
			AddProblems(Problems(Result.DataObject(), TEXT("denied")));
		}
		Refresh(Files);
		return bOk;
	}

	TArray<FString> ToRevert = Files;
	if (ToRevert.Num() == 0)
	{
		if (!bRevertAll)
		{
			return true;
		}
		ToRevert.Add(AmbarCli::NormalizePath(Context.Root));
	}

	// Remember which files are new: reverting them removes them, which the editor wants to hear about.
	TSet<FString> NewFiles;
	{
		TArray<FString> Plain;
		for (const FString& File : ToRevert)
		{
			if (!IsDirectory(File))
			{
				Plain.Add(File);
			}
		}
		if (Plain.Num() > 0 && FileInfos(Plain))
		{
			for (const FAmbarFileStatus& Status : Statuses)
			{
				if (!Status.bTracked && (Status.State == EAmbarFileState::Added || Status.State == EAmbarFileState::Moved))
				{
					NewFiles.Add(Status.Filename);
				}
			}
		}
		Statuses.Reset();
	}
	if (!bDeleteNewFilesOnRevert && NewFiles.Num() > 0)
	{
		ToRevert.RemoveAll([&NewFiles](const FString& File) { return NewFiles.Contains(File); });
		InfoMessages.Add(LOCTEXT("KeptNewFiles", "New files were kept (editor preference). Ambar will still submit them unless you delete them or add them to .ambarignore."));
		NewFiles.Reset();
	}

	bool bOk = true;
	if (ToRevert.Num() > 0)
	{
		FAmbarCliResult Result;
		bOk = Call({ TEXT("revert") }, ToRevert, Result);
		if (bOk)
		{
			const TSharedPtr<FJsonObject> Report = Result.DataObject();
			const TArray<FAmbarPathProblem> Skipped = Problems(Report, TEXT("skipped"));
			AddProblems(Skipped);
			bOk = Skipped.Num() == 0;
			FString Trash;
			if (Report.IsValid() && Report->TryGetStringField(TEXT("trash"), Trash) && !Trash.IsEmpty())
			{
				InfoMessages.Add(FText::Format(LOCTEXT("RevertTrash", "The replaced content was kept in Ambar's trash ({0}); `ambar restore` brings it back."), FText::FromString(Trash)));
			}
		}
	}
	for (const FString& File : NewFiles)
	{
		if (!FPaths::FileExists(File))
		{
			DeletedFiles.Add(File);
		}
	}
	if (Files.Num() == 0)
	{
		FullStatus();
	}
	else
	{
		Refresh(Files);
	}
	return bOk;
}

bool FAmbarSourceControlCommand::RunSync()
{
	TArray<FString> Args = { TEXT("sync") };
	if (!SyncRevision.IsEmpty())
	{
		Args.Add(TEXT("--to"));
		Args.Add(SyncRevision);
	}
	TArray<FString> Paths = Files;
	Paths.RemoveAll([this](const FString& File) { return AmbarCli::NormalizePath(File).Equals(AmbarCli::NormalizePath(Context.Root), ESearchCase::IgnoreCase); });
	FAmbarCliResult Result;
	bool bOk = Call(Args, Paths, Result, true);
	if (bOk && !Result.Data.IsValid())
	{
		InfoMessages.Add(LOCTEXT("NothingToSync", "Nothing to sync: Ambar has no files in those folders yet."));
	}
	else if (bOk)
	{
		const TSharedPtr<FJsonObject> Report = Result.DataObject();
		InfoMessages.Add(FText::Format(LOCTEXT("Synced", "Synced to change {0}: {1} updated, {2} deleted."),
			FText::AsNumber(Number(Report, TEXT("synced_to"))), FText::AsNumber(Number(Report, TEXT("updated"))), FText::AsNumber(Number(Report, TEXT("deleted")))));
		for (const FString& Merged : StringArray(Report, TEXT("merged")))
		{
			InfoMessages.Add(FText::Format(LOCTEXT("SyncMerged", "Merged your changes in {0} with the new revision."), FText::FromString(Merged)));
		}
		for (const FString& Conflict : StringArray(Report, TEXT("conflicts")))
		{
			ErrorMessages.Add(FText::Format(LOCTEXT("SyncConflict", "Conflict in {0}: changed here and on the server. Resolve it before submitting."), FText::FromString(Conflict)));
		}
		const TArray<FAmbarPathProblem> Skipped = Problems(Report, TEXT("skipped"));
		AddProblems(Skipped);
		bOk = Skipped.Num() == 0;
	}
	if (Paths.Num() == 0)
	{
		FullStatus();
	}
	else
	{
		Refresh(Paths);
	}
	return bOk;
}

bool FAmbarSourceControlCommand::RunResolve()
{
	FAmbarCliResult Result;
	bool bOk = Call({ TEXT("resolve"), TEXT("--mine") }, Files, Result);
	if (bOk)
	{
		const TArray<FAmbarPathProblem> Skipped = Problems(Result.DataObject(), TEXT("skipped"));
		AddProblems(Skipped);
		bOk = Skipped.Num() == 0;
	}
	Refresh(Files);
	return bOk;
}

// ───────────────────────────── queries ─────────────────────────────

bool FAmbarSourceControlCommand::Refresh(const TArray<FString>& Paths)
{
	TArray<FString> Directories;
	TArray<FString> Plain;
	const FString Root = AmbarCli::NormalizePath(Context.Root);
	for (const FString& Path : Paths)
	{
		if (Path.Equals(Root, ESearchCase::IgnoreCase))
		{
			return FullStatus();
		}
		(IsDirectory(Path) ? Directories : Plain).Add(Path);
	}
	bool bOk = true;
	if (Directories.Num() > 0)
	{
		bOk &= DirectoryStatus(Directories);
	}
	if (Plain.Num() > 0)
	{
		bOk &= FileInfos(Plain);
	}
	return bOk;
}

bool FAmbarSourceControlCommand::FullStatus()
{
	FAmbarCliResult Result;
	if (!Call({ TEXT("status") }, TArray<FString>(), Result))
	{
		return false;
	}
	FAmbarStatusScope Scope;
	Scope.bFull = true;
	if (!AmbarCli::ParseStatusReport(Context, Result.DataObject(), Scope.Report))
	{
		ErrorMessages.Add(LOCTEXT("BadStatus", "ambar status returned something unexpected."));
		return false;
	}
	Scope.Directories.Add(Scope.Report.Summary.Root);
	Workspace = Scope.Report.Summary;
	Scopes.Add(MoveTemp(Scope));
	return true;
}

bool FAmbarSourceControlCommand::DirectoryStatus(const TArray<FString>& Directories)
{
	FAmbarCliResult Result;
	if (!Call({ TEXT("status") }, Directories, Result, true))
	{
		return false;
	}
	FAmbarStatusScope Scope;
	// No data: the folders hold no versioned files yet, so an empty report is the truth.
	if (Result.Data.IsValid() && !AmbarCli::ParseStatusReport(Context, Result.DataObject(), Scope.Report))
	{
		return false;
	}
	for (const FString& Directory : Directories)
	{
		Scope.Directories.Add(AmbarCli::NormalizePath(Directory) + TEXT("/"));
	}
	Scopes.Add(MoveTemp(Scope));
	return true;
}

bool FAmbarSourceControlCommand::FileInfos(const TArray<FString>& Paths)
{
	bool bOk = true;
	for (int32 Start = 0; Start < Paths.Num(); Start += MaxPathsPerCall)
	{
		const int32 Count = FMath::Min(MaxPathsPerCall, Paths.Num() - Start);
		TArray<FString> Batch(Paths.GetData() + Start, Count);
		FAmbarCliResult Result;
		if (!Call({ TEXT("info") }, Batch, Result))
		{
			bOk = false;
			continue;
		}
		if (!Result.Data.IsValid() || Result.Data->Type != EJson::Array)
		{
			ErrorMessages.Add(LOCTEXT("BadInfo", "ambar info returned something unexpected."));
			bOk = false;
			continue;
		}
		for (const TSharedPtr<FJsonValue>& Value : Result.Data->AsArray())
		{
			FAmbarFileStatus Status;
			if (Value.IsValid() && AmbarCli::ParseFileInfo(Context, Value->AsObject(), Status))
			{
				Statuses.Add(MoveTemp(Status));
			}
		}
	}
	return bOk;
}

bool FAmbarSourceControlCommand::History(const FString& File)
{
	const FAmbarCliResult Result = AmbarCli::Run(Context, { TEXT("history"), AmbarCli::ToRelative(Context, File), TEXT("--limit"), TEXT("100") }, TArray<FString>(), &bCancel);
	TArray<FAmbarChange>& Changes = Histories.FindOrAdd(File);
	Changes.Reset();
	if (!Result.bOk)
	{
		// A file that was never submitted simply has no history.
		if (Result.ErrorCode != TEXT("not_found"))
		{
			AddError(Result);
		}
		return false;
	}
	if (Result.Data.IsValid() && Result.Data->Type == EJson::Array)
	{
		for (const TSharedPtr<FJsonValue>& Value : Result.Data->AsArray())
		{
			FAmbarChange Change;
			if (Value.IsValid() && AmbarCli::ParseChange(Value->AsObject(), Change))
			{
				Changes.Add(Change);
			}
		}
	}
	// Newest first, whatever order the CLI uses.
	Changes.Sort([](const FAmbarChange& A, const FAmbarChange& B) { return A.Change > B.Change; });
	return true;
}

// ───────────────────────────── helpers ─────────────────────────────

bool FAmbarSourceControlCommand::Call(const TArray<FString>& Args, const TArray<FString>& Paths, FAmbarCliResult& OutResult, bool bUnmatchedIsEmpty)
{
	OutResult = AmbarCli::Run(Context, Args, RelativePaths(Paths), &bCancel);
	if (!OutResult.bOk && bUnmatchedIsEmpty && OutResult.ErrorCode == TEXT("not_found"))
	{
		OutResult.Data.Reset();
		return true;
	}
	if (!OutResult.bOk)
	{
		AddError(OutResult);
		return false;
	}
	return true;
}

void FAmbarSourceControlCommand::AddError(const FAmbarCliResult& Result)
{
	if (!Result.bLaunched || Result.ErrorCode == TEXT("offline") || Result.ErrorCode == TEXT("server_identity") || Result.ErrorCode == TEXT("unauthorized"))
	{
		bConnectionFailed = true;
	}
	ErrorMessages.Add(Result.DescribeError());
}

void FAmbarSourceControlCommand::AddProblems(const TArray<FAmbarPathProblem>& InProblems)
{
	for (const FAmbarPathProblem& Problem : InProblems)
	{
		ErrorMessages.Add(FText::Format(LOCTEXT("PathProblem", "{0}: {1}"), FText::FromString(Problem.Path), FText::FromString(Problem.Message)));
	}
}

TArray<FString> FAmbarSourceControlCommand::RelativePaths(const TArray<FString>& Paths) const
{
	TArray<FString> Out;
	Out.Reserve(Paths.Num());
	for (const FString& Path : Paths)
	{
		const FString Relative = AmbarCli::ToRelative(Context, Path);
		// The root itself is ".", which Ambar reads as the whole workspace.
		Out.Add(Relative.IsEmpty() ? FString(TEXT(".")) : Relative);
	}
	return Out;
}

bool FAmbarSourceControlCommand::IsDirectory(const FString& Path)
{
	return IFileManager::Get().DirectoryExists(*Path);
}

#undef LOCTEXT_NAMESPACE
