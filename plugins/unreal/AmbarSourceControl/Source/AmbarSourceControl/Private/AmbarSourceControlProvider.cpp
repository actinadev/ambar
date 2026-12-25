// Copyright (c) Ambar contributors. MIT License.

#include "AmbarSourceControlProvider.h"

#include "AmbarSourceControlCommand.h"
#include "AmbarSourceControlRevision.h"
#include "AmbarSourceControlUtils.h"
#include "HAL/PlatformProcess.h"
#include "HAL/PlatformTime.h"
#include "ISourceControlLabel.h"
#include "Misc/App.h"
#include "Misc/ConfigCacheIni.h"
#include "Misc/Paths.h"
#include "Misc/QueuedThreadPool.h"
#include "SAmbarSourceControlSettings.h"
#include "ScopedSourceControlProgress.h"
#include "SourceControlHelpers.h"
#include "SourceControlOperations.h"

#define LOCTEXT_NAMESPACE "AmbarSourceControl"

const FName FAmbarSourceControlProvider::ProviderName("Ambar");

namespace
{
	const TCHAR* SettingsSection = TEXT("AmbarSourceControl.AmbarSourceControlSettings");

	bool IsUnder(const FString& File, const FString& DirectoryWithSlash)
	{
		return (File + TEXT("/")).StartsWith(DirectoryWithSlash, ESearchCase::IgnoreCase);
	}
}

FAmbarSourceControlProvider::FAmbarSourceControlProvider() = default;

FAmbarSourceControlProvider::~FAmbarSourceControlProvider()
{
	Close();
}

// ───────────────────────────── lifetime ─────────────────────────────

void FAmbarSourceControlProvider::LoadSettings()
{
	const FString& Ini = SourceControlHelpers::GetSettingsIni();
	GConfig->GetString(SettingsSection, TEXT("BinaryPath"), ExecutableOverride, Ini);
	GConfig->GetFloat(SettingsSection, TEXT("RefreshIntervalSeconds"), RefreshIntervalSeconds, Ini);
	RefreshIntervalSeconds = RefreshIntervalSeconds <= 0.f ? 0.f : FMath::Max(RefreshIntervalSeconds, 5.f);
}

void FAmbarSourceControlProvider::SaveSettings() const
{
	const FString& Ini = SourceControlHelpers::GetSettingsIni();
	GConfig->SetString(SettingsSection, TEXT("BinaryPath"), *ExecutableOverride, Ini);
	GConfig->Flush(false, Ini);
}

void FAmbarSourceControlProvider::Rediscover()
{
	Context.Exe = AmbarCli::FindExecutable(ExecutableOverride);
	Context.Root = AmbarCli::FindWorkspaceRoot(FPaths::ConvertRelativePathToFull(FPaths::ProjectDir()));
}

void FAmbarSourceControlProvider::Init(bool bForceConnection)
{
	LoadSettings();
	Rediscover();
	if (Context.Root.IsEmpty())
	{
		// Not an Ambar workspace: stay idle, no process is started.
		UE_LOG(LogAmbarSourceControl, Log, TEXT("%s is not inside an Ambar workspace."), *FPaths::ConvertRelativePathToFull(FPaths::ProjectDir()));
		return;
	}
	if (Context.Exe.IsEmpty())
	{
		UE_LOG(LogAmbarSourceControl, Warning, TEXT("The project is in an Ambar workspace (%s) but the ambar executable was not found."), *Context.Root);
		return;
	}
	if (!bConnected)
	{
		Execute(ISourceControlOperation::Create<FConnect>(), nullptr, TArray<FString>(), bForceConnection ? EConcurrency::Synchronous : EConcurrency::Asynchronous);
	}
}

void FAmbarSourceControlProvider::Close()
{
	for (FAmbarSourceControlCommand* Command : CommandQueue)
	{
		Command->bCancel = true;
	}
	for (FAmbarSourceControlCommand* Command : CommandQueue)
	{
		if (!Command->bDone && GThreadPool && GThreadPool->RetractQueuedWork(Command))
		{
			Command->bDone = true;
		}
		while (!Command->bDone)
		{
			FPlatformProcess::Sleep(0.01f);
		}
		delete Command;
	}
	CommandQueue.Reset();
	StateCache.Reset();
	bConnected = false;
	bConnectAttempted = false;
	bHaveSummary = false;
	bPollInFlight = false;
	bCacheRefreshInFlight = false;
	Summary = FAmbarWorkspaceSummary();
}

// ───────────────────────────── status ─────────────────────────────

const FName& FAmbarSourceControlProvider::GetName() const
{
	return ProviderName;
}

FText FAmbarSourceControlProvider::GetConnectionText() const
{
	if (Context.Exe.IsEmpty())
	{
		return LOCTEXT("NoExe", "The ambar executable was not found. Install Ambar or set its path below.");
	}
	if (Context.Root.IsEmpty())
	{
		return LOCTEXT("NoWorkspace", "This project is not inside an Ambar workspace. Run `ambar clone` or `ambar create` (or use the Ambar window) first.");
	}
	if (!bConnected)
	{
		if (!LastError.IsEmpty())
		{
			return LastError;
		}
		return bConnectAttempted ? LOCTEXT("NotConnected", "Not connected.") : LOCTEXT("NotConnectedYet", "Not connected yet: click Accept Settings.");
	}
	if (!Summary.bOnline)
	{
		return FText::Format(LOCTEXT("Offline", "Offline: the server is not reachable. Synced to change {0}."), FText::AsNumber(Summary.SyncedTo));
	}
	if (Summary.Head > Summary.SyncedTo)
	{
		return FText::Format(LOCTEXT("OnlineBehind", "Online. Synced to change {0}; the server is at {1}."), FText::AsNumber(Summary.SyncedTo), FText::AsNumber(Summary.Head));
	}
	return FText::Format(LOCTEXT("Online", "Online, at the latest change ({0})."), FText::AsNumber(Summary.Head));
}

FText FAmbarSourceControlProvider::GetStatusText() const
{
	FFormatNamedArguments Args;
	Args.Add(TEXT("Root"), FText::FromString(Context.Root.IsEmpty() ? FString(TEXT("-")) : Context.Root));
	Args.Add(TEXT("Project"), FText::FromString(Summary.ProjectName));
	Args.Add(TEXT("Server"), FText::FromString(Summary.Server));
	Args.Add(TEXT("User"), FText::FromString(Summary.User));
	Args.Add(TEXT("State"), GetConnectionText());
	Args.Add(TEXT("Changes"), FText::AsNumber(Summary.NumChanges));
	return FText::Format(LOCTEXT("StatusText", "Workspace: {Root}\nProject: {Project}\nServer: {Server}\nUser: {User}\n{State}\nLocal changes: {Changes}"), Args);
}

TMap<ISourceControlProvider::EStatus, FString> FAmbarSourceControlProvider::GetStatus() const
{
	TMap<EStatus, FString> Result;
	Result.Add(EStatus::Enabled, IsEnabled() ? TEXT("Yes") : TEXT("No"));
	Result.Add(EStatus::Connected, (IsAvailable() && Summary.bOnline) ? TEXT("Yes") : TEXT("No"));
	Result.Add(EStatus::User, Summary.User);
	Result.Add(EStatus::Repository, Summary.ProjectName);
	Result.Add(EStatus::Remote, Summary.Server);
	Result.Add(EStatus::Workspace, Summary.WorkspaceId);
	Result.Add(EStatus::WorkspacePath, Context.Root);
	Result.Add(EStatus::Changeset, FString::Printf(TEXT("%lld"), Summary.SyncedTo));
	Result.Add(EStatus::PluginVersion, TEXT("0.2.0"));
	return Result;
}

bool FAmbarSourceControlProvider::IsEnabled() const
{
	return true;
}

bool FAmbarSourceControlProvider::IsAvailable() const
{
	return bConnected;
}

#if UE_VERSION_OLDER_THAN(5, 8, 0)
TOptional<bool> FAmbarSourceControlProvider::IsAtLatestRevision() const
{
	return bHaveSummary ? TOptional<bool>(Summary.SyncedTo >= Summary.Head) : TOptional<bool>();
}

TOptional<int> FAmbarSourceControlProvider::GetNumLocalChanges() const
{
	return bHaveSummary ? TOptional<int>(Summary.NumChanges) : TOptional<int>();
}
#else
TOptional<bool> FAmbarSourceControlProvider::HasChangesToSync() const
{
	return bHaveSummary ? TOptional<bool>(Summary.Head > Summary.SyncedTo) : TOptional<bool>();
}

TOptional<bool> FAmbarSourceControlProvider::HasChangesToCheckIn() const
{
	return bHaveSummary ? TOptional<bool>(Summary.NumChanges > 0) : TOptional<bool>();
}
#endif

// ───────────────────────────── states ─────────────────────────────

FAmbarSourceControlStateRef FAmbarSourceControlProvider::FindOrAddState(const FString& Filename)
{
	if (FAmbarSourceControlStateRef* Found = StateCache.Find(Filename))
	{
		return *Found;
	}
	FAmbarSourceControlStateRef State = MakeShared<FAmbarSourceControlState, ESPMode::ThreadSafe>(Filename);
	StateCache.Add(Filename, State);
	return State;
}

ECommandResult::Type FAmbarSourceControlProvider::GetState(const TArray<FString>& InFiles, TArray<FSourceControlStateRef>& OutState, EStateCacheUsage::Type InStateCacheUsage)
{
	TArray<FString> Files;
	Files.Reserve(InFiles.Num());
	for (const FString& File : SourceControlHelpers::AbsoluteFilenames(InFiles))
	{
		Files.Add(AmbarCli::NormalizePath(File));
	}
	if (InStateCacheUsage == EStateCacheUsage::ForceUpdate && Files.Num() > 0)
	{
		Execute(ISourceControlOperation::Create<FUpdateStatus>(), nullptr, Files, EConcurrency::Synchronous);
	}
	for (const FString& File : Files)
	{
		OutState.Add(FindOrAddState(File));
	}
	return ECommandResult::Succeeded;
}

ECommandResult::Type FAmbarSourceControlProvider::GetState(const TArray<FSourceControlChangelistRef>& InChangelists, TArray<FSourceControlChangelistStateRef>& OutState, EStateCacheUsage::Type InStateCacheUsage)
{
	return ECommandResult::Failed;
}

TArray<FSourceControlStateRef> FAmbarSourceControlProvider::GetCachedStateByPredicate(TFunctionRef<bool(const FSourceControlStateRef&)> Predicate) const
{
	TArray<FSourceControlStateRef> Result;
	for (const TPair<FString, FAmbarSourceControlStateRef>& Pair : StateCache)
	{
		FSourceControlStateRef State = Pair.Value;
		if (Predicate(State))
		{
			Result.Add(State);
		}
	}
	return Result;
}

FDelegateHandle FAmbarSourceControlProvider::RegisterSourceControlStateChanged_Handle(const FSourceControlStateChanged::FDelegate& SourceControlStateChanged)
{
	return OnSourceControlStateChanged.Add(SourceControlStateChanged);
}

void FAmbarSourceControlProvider::UnregisterSourceControlStateChanged_Handle(FDelegateHandle Handle)
{
	OnSourceControlStateChanged.Remove(Handle);
}

TArray<TSharedRef<ISourceControlLabel>> FAmbarSourceControlProvider::GetLabels(const FString& InMatchingSpec) const
{
	return TArray<TSharedRef<ISourceControlLabel>>();
}

TArray<FSourceControlChangelistRef> FAmbarSourceControlProvider::GetChangelists(EStateCacheUsage::Type InStateCacheUsage)
{
	return TArray<FSourceControlChangelistRef>();
}

// ───────────────────────────── operations ─────────────────────────────

bool FAmbarSourceControlProvider::CanExecuteOperation(const FSourceControlOperationRef& InOperation) const
{
	static const FName Supported[] = {
		"Connect", "UpdateStatus", "CheckOut", "CheckIn", "MarkForAdd", "Delete", "Revert", "Sync", "Copy", "Resolve",
	};
	const FName Name = InOperation->GetName();
	for (const FName& Candidate : Supported)
	{
		if (Candidate == Name)
		{
			return true;
		}
	}
	return false;
}

bool FAmbarSourceControlProvider::CanCancelOperation(const FSourceControlOperationRef& InOperation) const
{
	for (const FAmbarSourceControlCommand* Command : CommandQueue)
	{
		if (Command->Operation == InOperation && !Command->bDone)
		{
			return true;
		}
	}
	return false;
}

void FAmbarSourceControlProvider::CancelOperation(const FSourceControlOperationRef& InOperation)
{
	for (FAmbarSourceControlCommand* Command : CommandQueue)
	{
		if (Command->Operation == InOperation)
		{
			Command->bCancel = true;
		}
	}
}

ECommandResult::Type FAmbarSourceControlProvider::Execute(const FSourceControlOperationRef& InOperation, FSourceControlChangelistPtr InChangelist, const TArray<FString>& InFiles,
	EConcurrency::Type InConcurrency, const FSourceControlOperationComplete& InOperationCompleteDelegate)
{
	const FName Name = InOperation->GetName();
	auto Fail = [&](const FText& Error)
	{
		InOperation->AddErrorMessge(Error);
		if (Name == "Connect")
		{
			StaticCastSharedRef<FConnect>(InOperation)->SetErrorText(Error);
			LastError = Error;
			bConnectAttempted = true;
		}
		InOperationCompleteDelegate.ExecuteIfBound(InOperation, ECommandResult::Failed);
		return ECommandResult::Failed;
	};

	if (!CanExecuteOperation(InOperation))
	{
		return Fail(FText::Format(LOCTEXT("UnsupportedOp", "Ambar does not support the operation {0}."), FText::FromName(Name)));
	}

	// The executable and the workspace may have appeared since the last look (cheap: file checks only).
	if (Context.Root.IsEmpty() || Context.Exe.IsEmpty() || Name == "Connect")
	{
		Rediscover();
	}
	if (Context.Exe.IsEmpty())
	{
		return Fail(LOCTEXT("ExeMissing", "The ambar executable was not found. Install Ambar (it goes to ~/.ambar/bin), or set its path in Revision Control > Change Revision Control Settings."));
	}
	if (Context.Root.IsEmpty())
	{
		return Fail(FText::Format(LOCTEXT("NotWorkspace", "{0} is not inside an Ambar workspace. Clone the project with Ambar (or run `ambar create` in its folder) and reopen it."),
			FText::FromString(FPaths::ConvertRelativePathToFull(FPaths::ProjectDir()))));
	}

	// Files outside the workspace have an unknown state and are left out of the command.
	TArray<FString> Inside;
	TArray<FString> Outside;
	for (const FString& File : SourceControlHelpers::AbsoluteFilenames(InFiles))
	{
		const FString Normalized = AmbarCli::NormalizePath(File);
		(AmbarCli::IsInWorkspace(Context, Normalized) ? Inside : Outside).Add(Normalized);
	}
	for (const FString& File : Outside)
	{
		FindOrAddState(File);
	}
	if (InFiles.Num() > 0 && Inside.Num() == 0)
	{
		if (Name == "UpdateStatus")
		{
			InOperationCompleteDelegate.ExecuteIfBound(InOperation, ECommandResult::Succeeded);
			return ECommandResult::Succeeded;
		}
		return Fail(FText::Format(LOCTEXT("OutsideWorkspace", "{0}: not inside the Ambar workspace {1}."), FText::FromString(Outside[0]), FText::FromString(Context.Root)));
	}
	if (Outside.Num() > 0 && Name != "UpdateStatus")
	{
		InOperation->AddInfoMessge(FText::Format(LOCTEXT("SkippedOutside", "{0} file(s) outside the Ambar workspace were skipped."), FText::AsNumber(Outside.Num())));
	}

	FAmbarSourceControlCommand* Command = new FAmbarSourceControlCommand(InOperation, Context, Inside, InConcurrency, InOperationCompleteDelegate);
	if (Name == "CheckIn")
	{
		Command->CheckInMessage = StaticCastSharedRef<FCheckIn>(InOperation)->GetDescription().ToString();
	}
	else if (Name == "UpdateStatus")
	{
		Command->bUpdateHistory = StaticCastSharedRef<FUpdateStatus>(InOperation)->ShouldUpdateHistory();
	}
	else if (Name == "Revert")
	{
		const TSharedRef<FRevert, ESPMode::ThreadSafe> Revert = StaticCastSharedRef<FRevert>(InOperation);
		Command->bSoftRevert = Revert->IsSoftRevert();
		Command->bRevertAll = Revert->IsRevertAll();
		Command->bDeleteNewFilesOnRevert = Revert->ShouldDeleteNewFiles();
	}
	else if (Name == "Sync")
	{
		const TSharedRef<FSync, ESPMode::ThreadSafe> Sync = StaticCastSharedRef<FSync>(InOperation);
		if (!Sync->IsHeadRevisionFlagSet())
		{
			Command->SyncRevision = Sync->GetRevision();
		}
	}

	return InConcurrency == EConcurrency::Synchronous ? RunSynchronously(Command) : Queue(Command);
}

ECommandResult::Type FAmbarSourceControlProvider::Queue(FAmbarSourceControlCommand* Command)
{
	CommandQueue.Add(Command);
	if (GThreadPool)
	{
		GThreadPool->AddQueuedWork(Command);
	}
	else
	{
		Command->Run();
	}
	return ECommandResult::Succeeded;
}

ECommandResult::Type FAmbarSourceControlProvider::RunSynchronously(FAmbarSourceControlCommand* Command)
{
	if (AmbarRun::CanShowDialogs() && GThreadPool)
	{
		// Keep the editor painting (and cancellable) while ambar works.
		GThreadPool->AddQueuedWork(Command);
		{
			FScopedSourceControlProgress Progress(Command->Operation->GetInProgressString(), FSimpleDelegate::CreateLambda([Command]() { Command->bCancel = true; }));
			while (!Command->bDone)
			{
				Progress.Tick();
				FPlatformProcess::Sleep(0.01f);
			}
		}
	}
	else
	{
		Command->Run();
	}
	return Finish(Command);
}

void FAmbarSourceControlProvider::Tick()
{
	// Finish in submission order; a delegate may queue new commands, so collect first.
	TArray<FAmbarSourceControlCommand*> Done;
	for (int32 Index = 0; Index < CommandQueue.Num(); ++Index)
	{
		if (CommandQueue[Index]->bDone)
		{
			Done.Add(CommandQueue[Index]);
			CommandQueue.RemoveAt(Index--);
		}
	}
	for (FAmbarSourceControlCommand* Command : Done)
	{
		Finish(Command);
	}
	TickBackgroundRefresh();
}

ECommandResult::Type FAmbarSourceControlProvider::Finish(FAmbarSourceControlCommand* Command)
{
	const FName Name = Command->Operation->GetName();
	const FDateTime Now = FDateTime::Now();
	bool bChanged = false;

	if (Command->Workspace.IsSet())
	{
		ApplyWorkspace(Command->Workspace.GetValue());
	}
	for (const FAmbarStatusScope& Scope : Command->Scopes)
	{
		bChanged |= ApplyScope(Scope, Now);
		if (Scope.bFull)
		{
			LastPollTime = FPlatformTime::Seconds();
		}
	}
	for (const FAmbarFileStatus& Status : Command->Statuses)
	{
		bChanged |= ApplyStatus(Status, Now);
	}
	for (const TPair<FString, TArray<FAmbarChange>>& History : Command->Histories)
	{
		ApplyHistory(History.Key, History.Value);
		bChanged = true;
	}

	if (Name == "Connect")
	{
		bConnectAttempted = true;
		bConnected = Command->bSucceeded;
		LastError = Command->ErrorMessages.Num() > 0 ? Command->ErrorMessages[0] : FText();
		if (!Command->bSucceeded)
		{
			StaticCastSharedRef<FConnect>(Command->Operation)->SetErrorText(LastError);
		}
	}
	else if (Command->bSucceeded && !bConnected && Command->Workspace.IsSet())
	{
		// A successful full status is as good as a connect.
		bConnected = true;
		LastError = FText();
	}
	if (Name == "Revert")
	{
		const TSharedRef<FRevert, ESPMode::ThreadSafe> Revert = StaticCastSharedRef<FRevert>(Command->Operation);
		for (const FString& File : Command->DeletedFiles)
		{
			Revert->AddDeletedFile(File);
		}
	}
	if (Name == "CheckIn" && Command->bSucceeded)
	{
		StaticCastSharedRef<FCheckIn>(Command->Operation)->SetSuccessMessage(Command->SuccessMessage);
	}

	if (!Command->bBackground)
	{
		FSourceControlResultInfo Info;
		Info.InfoMessages = Command->InfoMessages;
		Info.ErrorMessages = Command->ErrorMessages;
		Command->Operation->AppendResultInfo(Info);
		if (Command->Operation->ShouldLogErrors())
		{
			for (const FText& Error : Command->ErrorMessages)
			{
				UE_LOG(LogAmbarSourceControl, Warning, TEXT("%s: %s"), *Name.ToString(), *Error.ToString());
			}
		}
		if (Command->Operation->ShouldLogInfos())
		{
			for (const FText& Message : Command->InfoMessages)
			{
				UE_LOG(LogAmbarSourceControl, Log, TEXT("%s: %s"), *Name.ToString(), *Message.ToString());
			}
		}
	}
	else
	{
		for (const FText& Error : Command->ErrorMessages)
		{
			UE_LOG(LogAmbarSourceControl, Verbose, TEXT("Background refresh: %s"), *Error.ToString());
		}
		if (Command->bCacheRefresh)
		{
			bCacheRefreshInFlight = false;
		}
		else
		{
			bPollInFlight = false;
		}
	}

	if (bChanged)
	{
		OnSourceControlStateChanged.Broadcast();
	}

	ECommandResult::Type Result = ECommandResult::Failed;
	if (Command->bCancel)
	{
		Result = ECommandResult::Cancelled;
	}
	else if (Command->bSucceeded)
	{
		Result = ECommandResult::Succeeded;
	}
	Command->Delegate.ExecuteIfBound(Command->Operation, Result);

	// A sync moves revisions of files that may not be in its report: refresh what the editor has cached.
	if (Name == "Sync")
	{
		QueueCacheRefresh();
	}
	delete Command;
	return Result;
}

bool FAmbarSourceControlProvider::ApplyStatus(const FAmbarFileStatus& Status, const FDateTime& Now)
{
	FAmbarSourceControlStateRef State = FindOrAddState(Status.Filename);
	State->Info = Status;
	State->Info.Filename = State->GetFilename();
	State->TimeStamp = Now;
	return true;
}

bool FAmbarSourceControlProvider::ApplyScope(const FAmbarStatusScope& Scope, const FDateTime& Now)
{
	const FAmbarStatusReport& Report = Scope.Report;
	TSet<FString> Mentioned;
	for (const FAmbarFileStatus& File : Report.Files)
	{
		ApplyStatus(File, Now);
		Mentioned.Add(File.Filename);
	}

	// Cached files the report does not mention have no local change and no lock of ours.
	for (TPair<FString, FAmbarSourceControlStateRef>& Pair : StateCache)
	{
		if (Mentioned.Contains(Pair.Key))
		{
			continue;
		}
		bool bInScope = false;
		for (const FString& Directory : Scope.Directories)
		{
			if (IsUnder(Pair.Key, Directory))
			{
				bInScope = true;
				break;
			}
		}
		FAmbarFileStatus& Info = Pair.Value->Info;
		if (!bInScope || Info.State == EAmbarFileState::Unknown || Info.State == EAmbarFileState::Ignored
			|| (Info.State == EAmbarFileState::Missing && !Info.bTracked))
		{
			continue;
		}
		if (Info.State == EAmbarFileState::Deleted)
		{
			// The deletion was submitted (or reverted; the cache refresh sorts that out).
			Info.State = FPaths::FileExists(Pair.Key) ? EAmbarFileState::Unchanged : EAmbarFileState::Missing;
			Info.bTracked = Info.State == EAmbarFileState::Unchanged;
		}
		else if ((Info.State == EAmbarFileState::Added || Info.State == EAmbarFileState::Moved) && !FPaths::FileExists(Pair.Key))
		{
			// A new file that is gone again was never submitted.
			Info.State = EAmbarFileState::Missing;
			Info.bTracked = false;
		}
		else
		{
			Info.State = EAmbarFileState::Unchanged;
			Info.bTracked = true;
		}
		Info.Warnings.Reset();
		Info.MovedFrom.Reset();
		if (const FAmbarLock* Lock = Report.OtherLocks.Find(Pair.Key))
		{
			Info.Lock = *Lock;
		}
		else
		{
			Info.Lock.Reset();
		}
		Info.bWritable = !Info.bLockable;
		if (const FAmbarIncoming* Incoming = Report.Incoming.Find(Pair.Key))
		{
			Info.HeadRev = Incoming->Rev;
			Info.bHeadDeleted = Incoming->bDeleted;
		}
		else if (Report.bIncomingComplete)
		{
			Info.HeadRev = FMath::Max(Info.HaveRev, Info.HeadRev);
			Info.HaveRev = Info.HeadRev;
			Info.bHeadDeleted = false;
		}
		Pair.Value->TimeStamp = Now;
	}
	return true;
}

void FAmbarSourceControlProvider::ApplyHistory(const FString& Filename, const TArray<FAmbarChange>& Changes)
{
	FAmbarSourceControlStateRef State = FindOrAddState(Filename);
	State->History.Reset();
	for (int32 Index = 0; Index < Changes.Num(); ++Index)
	{
		// Newest first. The oldest entry created the file; a deleted head was a delete.
		FString Action = TEXT("edit");
		if (Index == Changes.Num() - 1)
		{
			Action = TEXT("add");
		}
		if (Index == 0 && State->Info.bHeadDeleted && Changes[Index].Change == State->Info.HeadRev)
		{
			Action = TEXT("delete");
		}
		const int64 Size = Changes[Index].Change == State->Info.HaveRev ? State->Info.Size : 0;
		State->History.Add(MakeShared<FAmbarSourceControlRevision, ESPMode::ThreadSafe>(Context, Filename, Changes[Index], Action, Size));
	}
}

void FAmbarSourceControlProvider::ApplyWorkspace(const FAmbarWorkspaceSummary& NewSummary)
{
	const bool bMoved = bHaveSummary
		&& (NewSummary.Head != Summary.Head || NewSummary.SyncedTo != Summary.SyncedTo || NewSummary.LockSignature != Summary.LockSignature);
	Summary = NewSummary;
	bHaveSummary = true;
	if (!NewSummary.Root.IsEmpty())
	{
		Context.Root = NewSummary.Root;
	}
	if (bMoved)
	{
		// Someone submitted, synced or (un)locked: revisions and locks of cached files may be stale.
		QueueCacheRefresh();
	}
}

// ───────────────────────────── background refresh ─────────────────────────────

void FAmbarSourceControlProvider::TickBackgroundRefresh()
{
	if (!bConnected || RefreshIntervalSeconds <= 0.f || bPollInFlight || Context.Root.IsEmpty() || Context.Exe.IsEmpty())
	{
		return;
	}
	if (!GIsEditor || IsRunningCommandlet() || FApp::IsUnattended() || !FApp::HasFocus())
	{
		return;
	}
	const double Now = FPlatformTime::Seconds();
	if (Now - LastPollTime < RefreshIntervalSeconds)
	{
		return;
	}
	LastPollTime = Now;
	bPollInFlight = true;
	FAmbarSourceControlCommand* Command = new FAmbarSourceControlCommand(ISourceControlOperation::Create<FUpdateStatus>(), Context, TArray<FString>(),
		EConcurrency::Asynchronous, FSourceControlOperationComplete());
	Command->bBackground = true;
	Queue(Command);
}

void FAmbarSourceControlProvider::QueueCacheRefresh()
{
	if (bCacheRefreshInFlight || Context.Root.IsEmpty() || Context.Exe.IsEmpty())
	{
		return;
	}
	TArray<FString> Files;
	for (const TPair<FString, FAmbarSourceControlStateRef>& Pair : StateCache)
	{
		if (AmbarCli::IsInWorkspace(Context, Pair.Key) && !Pair.Key.Equals(AmbarCli::NormalizePath(Context.Root), ESearchCase::IgnoreCase))
		{
			Files.Add(Pair.Key);
		}
	}
	if (Files.Num() == 0)
	{
		return;
	}
	bCacheRefreshInFlight = true;
	FAmbarSourceControlCommand* Command = new FAmbarSourceControlCommand(ISourceControlOperation::Create<FUpdateStatus>(), Context, Files,
		EConcurrency::Asynchronous, FSourceControlOperationComplete());
	Command->bBackground = true;
	Command->bCacheRefresh = true;
	Queue(Command);
}

// ───────────────────────────── settings ─────────────────────────────

void FAmbarSourceControlProvider::SetExecutableOverride(const FString& Path)
{
	ExecutableOverride = Path.TrimStartAndEnd().TrimQuotes();
	SaveSettings();
	Rediscover();
}

void FAmbarSourceControlProvider::LaunchAmbarUi() const
{
	if (Context.Exe.IsEmpty())
	{
		return;
	}
	FString Params;
	if (!Context.Root.IsEmpty())
	{
		Params = TEXT("-C ") + AmbarCli::QuoteArg(AmbarCli::NormalizePath(Context.Root)) + TEXT(" ");
	}
	Params += TEXT("ui");
	FProcHandle Handle = FPlatformProcess::CreateProc(*Context.Exe, *Params, true, true, true, nullptr, 0, nullptr, nullptr);
	if (Handle.IsValid())
	{
		FPlatformProcess::CloseProc(Handle);
	}
	else
	{
		UE_LOG(LogAmbarSourceControl, Warning, TEXT("Could not start %s %s"), *Context.Exe, *Params);
	}
}

TSharedRef<SWidget> FAmbarSourceControlProvider::MakeSettingsWidget() const
{
	return SNew(SAmbarSourceControlSettings, const_cast<FAmbarSourceControlProvider*>(this));
}

#undef LOCTEXT_NAMESPACE
