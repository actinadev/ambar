// Copyright (c) Ambar contributors. MIT License.

// Running the `ambar` executable and reading its JSON envelope.
//
// Everything in this file is plain data and free functions, safe to use from worker threads. The
// types mirror the parts of crates/core/src/model.rs that the editor needs; unknown fields are
// ignored and missing ones take defaults, so newer CLIs keep working.

#pragma once

#include "CoreMinimal.h"
#include <atomic>

class FJsonObject;
class FJsonValue;

DECLARE_LOG_CATEGORY_EXTERN(LogAmbarSourceControl, Log, All);

/** `FileState` of model.rs, plus Unknown for files Ambar has not told us about (or outside the workspace). */
enum class EAmbarFileState : uint8
{
	Unknown,
	Unchanged,
	Added,
	Modified,
	Deleted,
	Moved,
	Conflict,
	Ignored,
	Missing,
};

/** `LockView` (from `info`/`status`) or `LockInfo` (others' locks in `status`). */
struct FAmbarLock
{
	FString User;
	/** Held by this workspace. */
	bool bMine = false;
	FString Agent;
	FString Device;
	int64 Since = 0;
};

/** `FileInfo`, with the path made absolute. */
struct FAmbarFileStatus
{
	/** Absolute, normalized ('/' separators). */
	FString Filename;
	EAmbarFileState State = EAmbarFileState::Unknown;
	bool bTracked = false;
	bool bLockable = false;
	bool bWritable = true;
	int64 HaveRev = 0;
	int64 HeadRev = 0;
	bool bHeadDeleted = false;
	int64 Size = 0;
	TOptional<FAmbarLock> Lock;
	FString MovedFrom;
	/** `Warning` values as sent (snake_case). */
	TArray<FString> Warnings;
};

/** `ChangeInfo`. */
struct FAmbarChange
{
	int64 Change = 0;
	FString User;
	FString Agent;
	FString Message;
	int64 Time = 0;
	int64 Files = 0;
};

/** `IncomingFile`. */
struct FAmbarIncoming
{
	FString Filename;
	bool bDeleted = false;
	int64 Rev = 0;
};

/** The parts of `StatusReport` + `WorkspaceInfo` the provider shows. */
struct FAmbarWorkspaceSummary
{
	FString Root;
	FString WorkspaceId;
	FString ProjectName;
	FString Server;
	FString User;
	bool bOnline = false;
	int64 SyncedTo = 0;
	int64 Head = 0;
	int32 NumChanges = 0;
	int32 NumConflicts = 0;
	int64 IncomingTotal = 0;
	/** Cheap fingerprint of everyone's locks; a change means cached lock states are stale. */
	uint32 LockSignature = 0;
	TArray<FString> Notes;
};

/** A whole `StatusReport`, paths absolute. */
struct FAmbarStatusReport
{
	FAmbarWorkspaceSummary Summary;
	/** Files that differ from the synced state, plus files checked out here and unmodified. */
	TArray<FAmbarFileStatus> Files;
	/** Other people's / workspaces' locks, keyed by absolute filename. */
	TMap<FString, FAmbarLock> OtherLocks;
	TMap<FString, FAmbarIncoming> Incoming;
	/** False when `incoming` was truncated: files missing from it may still be outdated. */
	bool bIncomingComplete = true;
};

/** `PathProblem`. */
struct FAmbarPathProblem
{
	FString Path;
	FString Code;
	FString Message;
};

/** One run of the executable. */
struct FAmbarCliResult
{
	/** The process started. */
	bool bLaunched = false;
	/** The envelope said ok. */
	bool bOk = false;
	bool bCancelled = false;
	int32 ExitCode = -1;
	/** `data` of the envelope. */
	TSharedPtr<FJsonValue> Data;
	FString ErrorCode;
	FString ErrorMessage;
	FString ErrorHint;
	TArray<FAmbarPathProblem> ErrorPaths;
	FString StdErr;

	/** Data as an object, or null. */
	TSharedPtr<FJsonObject> DataObject() const;
	/** One readable sentence (+ hint, + per-file reasons) for the message log. */
	FText DescribeError() const;
};

/** Where to find the executable and the workspace, captured on the game thread and copied into each command. */
struct FAmbarContext
{
	FString Exe;
	/** Absolute workspace root with a trailing '/'. */
	FString Root;
};

namespace AmbarCli
{
	/**
	 * Runs `ambar --json -C <Root> <Args...> [--paths-from <tmp>]`. Paths are written to a temporary file so
	 * the command line stays short; they may be absolute (inside the workspace) or root-relative.
	 * Blocking: call it from a worker thread, or accept the wait. Setting *Cancel kills the process.
	 */
	FAmbarCliResult Run(const FAmbarContext& Context, const TArray<FString>& Args, const TArray<FString>& Paths = TArray<FString>(), const std::atomic<bool>* Cancel = nullptr);

	/** Quotes one argument for a command line (MSVC runtime rules on Windows, which Rust's std follows). */
	FString QuoteArg(const FString& Arg);

	/** Absolute, '/'-separated, no trailing slash. */
	FString NormalizePath(const FString& Path);

	/** Root-relative form of an absolute path inside the root; empty for the root itself. */
	FString ToRelative(const FAmbarContext& Context, const FString& Absolute);

	bool IsInWorkspace(const FAmbarContext& Context, const FString& Absolute);

	/** Walks up from Dir looking for `.ambar/workspace.json`. Returns the root with a trailing '/', or empty. */
	FString FindWorkspaceRoot(const FString& Dir);

	/** The executable: Override if it exists, then PATH, then $AMBAR_HOME/bin, then ~/.ambar/bin. Empty if none. */
	FString FindExecutable(const FString& Override);

	// Parsers for the model.rs types; paths are made absolute against Context.Root.
	bool ParseFileInfo(const FAmbarContext& Context, const TSharedPtr<FJsonObject>& Object, FAmbarFileStatus& Out);
	bool ParseStatusReport(const FAmbarContext& Context, const TSharedPtr<FJsonObject>& Object, FAmbarStatusReport& Out);
	bool ParseChange(const TSharedPtr<FJsonObject>& Object, FAmbarChange& Out);
	EAmbarFileState ParseFileState(const FString& Value);
}
