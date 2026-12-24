// Copyright (c) Ambar contributors. MIT License.

#pragma once

#include "CoreMinimal.h"
#include "AmbarCli.h"
#include "ISourceControlOperation.h"
#include "ISourceControlProvider.h"
#include "Misc/IQueuedWork.h"
#include <atomic>

/** What a status-like query found, for the provider to apply to its cache on the game thread. */
struct FAmbarStatusScope
{
	/** Absolute directories (trailing '/'): every cached file below one that the report does not mention is clean. */
	TArray<FString> Directories;
	/** A status of the whole workspace: its summary describes the workspace. */
	bool bFull = false;
	FAmbarStatusReport Report;
};

/**
 * One operation, run by a worker thread (or inline for synchronous calls) and applied by the provider
 * on the game thread. Workers see only this object: no UObjects, no provider state.
 */
class FAmbarSourceControlCommand : public IQueuedWork
{
public:
	FAmbarSourceControlCommand(const FSourceControlOperationRef& InOperation, const FAmbarContext& InContext, const TArray<FString>& InFiles,
		EConcurrency::Type InConcurrency, const FSourceControlOperationComplete& InDelegate);

	/** Runs the operation; sets bDone at the end. */
	void Run();

	// IQueuedWork
	virtual void DoThreadedWork() override;
	virtual void Abandon() override;

	const FSourceControlOperationRef Operation;
	const FAmbarContext Context;
	/** Absolute, normalized, inside the workspace. */
	const TArray<FString> Files;
	const EConcurrency::Type Concurrency;
	FSourceControlOperationComplete Delegate;

	/** Internal refreshes (periodic polling) do not log and have no caller. */
	bool bBackground = false;
	/** An internal refresh of every cached file (as opposed to the periodic status). */
	bool bCacheRefresh = false;

	// Inputs copied from the operation on the game thread.
	FString CheckInMessage;
	bool bUpdateHistory = false;
	bool bSoftRevert = false;
	bool bRevertAll = false;
	bool bDeleteNewFilesOnRevert = true;
	FString SyncRevision;

	// Results.
	std::atomic<bool> bDone { false };
	std::atomic<bool> bCancel { false };
	bool bSucceeded = false;
	bool bConnectionFailed = false;
	TArray<FText> InfoMessages;
	TArray<FText> ErrorMessages;
	TArray<FAmbarFileStatus> Statuses;
	TArray<FAmbarStatusScope> Scopes;
	TMap<FString, TArray<FAmbarChange>> Histories;
	TOptional<FAmbarWorkspaceSummary> Workspace;
	TArray<FString> DeletedFiles;
	FText SuccessMessage;

private:
	bool RunConnect();
	bool RunUpdateStatus();
	bool RunCheckOut();
	bool RunCheckIn();
	bool RunMarkForAdd();
	bool RunDelete();
	bool RunRevert();
	bool RunSync();
	bool RunResolve();

	/** Re-reads the state of these files (or directories) after an operation. */
	bool Refresh(const TArray<FString>& Paths);
	bool FullStatus();
	bool FileInfos(const TArray<FString>& Paths);
	bool DirectoryStatus(const TArray<FString>& Directories);
	bool History(const FString& File);

	/**
	 * Runs the CLI; on failure records the error and returns false. With bUnmatchedIsEmpty, "nothing matches
	 * these paths" (a folder with no versioned files yet) is a success with no data.
	 */
	bool Call(const TArray<FString>& Args, const TArray<FString>& Paths, FAmbarCliResult& OutResult, bool bUnmatchedIsEmpty = false);
	void AddError(const FAmbarCliResult& Result);
	void AddProblems(const TArray<struct FAmbarPathProblem>& Problems);

	TArray<FString> RelativePaths(const TArray<FString>& Paths) const;
	static bool IsDirectory(const FString& Path);
};
