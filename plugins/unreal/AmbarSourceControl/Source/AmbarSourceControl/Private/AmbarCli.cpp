// Copyright (c) Ambar contributors. MIT License.

#include "AmbarCli.h"

#include "Dom/JsonObject.h"
#include "Dom/JsonValue.h"
#include "HAL/FileManager.h"
#include "HAL/PlatformMisc.h"
#include "HAL/PlatformProcess.h"
#include "Misc/FileHelper.h"
#include "Misc/Guid.h"
#include "Misc/Paths.h"
#include "Serialization/JsonReader.h"
#include "Serialization/JsonSerializer.h"

DEFINE_LOG_CATEGORY(LogAmbarSourceControl);

#define LOCTEXT_NAMESPACE "AmbarSourceControl"

namespace
{
	FString JsonString(const TSharedPtr<FJsonObject>& Object, const TCHAR* Key)
	{
		FString Value;
		if (Object.IsValid())
		{
			Object->TryGetStringField(Key, Value);
		}
		return Value;
	}

	int64 JsonInt(const TSharedPtr<FJsonObject>& Object, const TCHAR* Key)
	{
		double Value = 0;
		if (Object.IsValid())
		{
			Object->TryGetNumberField(Key, Value);
		}
		return static_cast<int64>(Value);
	}

	bool JsonBool(const TSharedPtr<FJsonObject>& Object, const TCHAR* Key, bool bDefault = false)
	{
		bool bValue = bDefault;
		if (Object.IsValid())
		{
			Object->TryGetBoolField(Key, bValue);
		}
		return bValue;
	}

	TSharedPtr<FJsonObject> JsonObject(const TSharedPtr<FJsonObject>& Object, const TCHAR* Key)
	{
		const TSharedPtr<FJsonObject>* Found = nullptr;
		if (Object.IsValid() && Object->TryGetObjectField(Key, Found) && Found)
		{
			return *Found;
		}
		return nullptr;
	}

	const TArray<TSharedPtr<FJsonValue>>& JsonArray(const TSharedPtr<FJsonObject>& Object, const TCHAR* Key)
	{
		static const TArray<TSharedPtr<FJsonValue>> Empty;
		const TArray<TSharedPtr<FJsonValue>>* Found = nullptr;
		if (Object.IsValid() && Object->TryGetArrayField(Key, Found) && Found)
		{
			return *Found;
		}
		return Empty;
	}

	FString Absolute(const FAmbarContext& Context, const FString& Path)
	{
		if (Path.IsEmpty())
		{
			return FString();
		}
		// Ambar prints workspace-relative paths; tolerate absolute ones.
		if (!FPaths::IsRelative(Path))
		{
			return AmbarCli::NormalizePath(Path);
		}
		return AmbarCli::NormalizePath(Context.Root / Path);
	}

	void ParseLock(const TSharedPtr<FJsonObject>& Object, FAmbarLock& Out)
	{
		Out.User = JsonString(Object, TEXT("user"));
		Out.bMine = JsonBool(Object, TEXT("mine"));
		Out.Agent = JsonString(Object, TEXT("agent"));
		Out.Device = JsonString(Object, TEXT("device"));
		Out.Since = JsonInt(Object, TEXT("since"));
	}

	/** Bytes of UTF-8 to FString in one go, so multi-byte characters split across pipe reads survive. */
	FString Utf8ToString(const TArray<uint8>& Bytes)
	{
		if (Bytes.Num() == 0)
		{
			return FString();
		}
		FUTF8ToTCHAR Converted(reinterpret_cast<const ANSICHAR*>(Bytes.GetData()), Bytes.Num());
		return FString(Converted.Length(), Converted.Get());
	}

	void Drain(void* Pipe, TArray<uint8>& Into)
	{
		TArray<uint8> Chunk;
		while (FPlatformProcess::ReadPipeToArray(Pipe, Chunk) && Chunk.Num() > 0)
		{
			Into.Append(Chunk);
			Chunk.Reset();
		}
	}

	/** The envelope is the last JSON object printed; anything before it (stray log lines) is ignored. */
	TSharedPtr<FJsonObject> ParseEnvelope(const FString& StdOut)
	{
		FString Trimmed = StdOut.TrimStartAndEnd();
		TArray<FString> Candidates;
		if (Trimmed.StartsWith(TEXT("{")))
		{
			Candidates.Add(Trimmed);
		}
		TArray<FString> Lines;
		Trimmed.ParseIntoArrayLines(Lines);
		for (int32 Index = Lines.Num() - 1; Index >= 0; --Index)
		{
			if (Lines[Index].TrimStart().StartsWith(TEXT("{\"ok\"")))
			{
				Candidates.Add(Lines[Index]);
				break;
			}
		}
		for (const FString& Candidate : Candidates)
		{
			TSharedPtr<FJsonObject> Envelope;
			TSharedRef<TJsonReader<>> Reader = TJsonReaderFactory<>::Create(Candidate);
			if (FJsonSerializer::Deserialize(Reader, Envelope) && Envelope.IsValid() && Envelope->HasField(TEXT("ok")))
			{
				return Envelope;
			}
		}
		return nullptr;
	}
}

TSharedPtr<FJsonObject> FAmbarCliResult::DataObject() const
{
	if (Data.IsValid() && Data->Type == EJson::Object)
	{
		return Data->AsObject();
	}
	return nullptr;
}

FText FAmbarCliResult::DescribeError() const
{
	FString Text = ErrorMessage.IsEmpty() ? FString(TEXT("Ambar reported an error.")) : ErrorMessage;
	if (!ErrorHint.IsEmpty())
	{
		Text += TEXT(" ") + ErrorHint;
	}
	const int32 Shown = FMath::Min(ErrorPaths.Num(), 20);
	for (int32 Index = 0; Index < Shown; ++Index)
	{
		Text += FString::Printf(TEXT("\n  %s: %s"), *ErrorPaths[Index].Path, *ErrorPaths[Index].Message);
	}
	if (ErrorPaths.Num() > Shown)
	{
		Text += FString::Printf(TEXT("\n  ... and %d more"), ErrorPaths.Num() - Shown);
	}
	return FText::FromString(Text);
}

FString AmbarCli::QuoteArg(const FString& Arg)
{
	bool bNeedsQuotes = Arg.IsEmpty();
	for (TCHAR Char : Arg)
	{
		if (Char == TEXT(' ') || Char == TEXT('\t') || Char == TEXT('\n') || Char == TEXT('\r') || Char == TEXT('"'))
		{
			bNeedsQuotes = true;
			break;
		}
	}
	if (!bNeedsQuotes)
	{
		return Arg;
	}
	// Backslashes are literal unless they precede a quote: then each one is doubled, and the quote escaped.
	FString Out = TEXT("\"");
	int32 Backslashes = 0;
	for (TCHAR Char : Arg)
	{
		if (Char == TEXT('\\'))
		{
			++Backslashes;
			continue;
		}
		if (Char == TEXT('"'))
		{
			Out += FString::ChrN(Backslashes * 2 + 1, TEXT('\\'));
			Out += TEXT("\"");
		}
		else
		{
			Out += FString::ChrN(Backslashes, TEXT('\\'));
			Out.AppendChar(Char);
		}
		Backslashes = 0;
	}
	Out += FString::ChrN(Backslashes * 2, TEXT('\\'));
	Out += TEXT("\"");
	return Out;
}

FString AmbarCli::NormalizePath(const FString& Path)
{
	FString Out = FPaths::ConvertRelativePathToFull(Path);
	FPaths::NormalizeFilename(Out);
	FPaths::RemoveDuplicateSlashes(Out);
	while (Out.Len() > 3 && Out.EndsWith(TEXT("/")))
	{
		Out.LeftChopInline(1);
	}
	return Out;
}

FString AmbarCli::ToRelative(const FAmbarContext& Context, const FString& Absolute)
{
	const FString WithSlash = NormalizePath(Absolute) + TEXT("/");
	if (Context.Root.IsEmpty() || !WithSlash.StartsWith(Context.Root, ESearchCase::IgnoreCase))
	{
		return Absolute;
	}
	FString Relative = WithSlash.RightChop(Context.Root.Len());
	Relative.LeftChopInline(1);
	return Relative;
}

bool AmbarCli::IsInWorkspace(const FAmbarContext& Context, const FString& Absolute)
{
	if (Context.Root.IsEmpty())
	{
		return false;
	}
	const FString WithSlash = NormalizePath(Absolute) + TEXT("/");
	if (!WithSlash.StartsWith(Context.Root, ESearchCase::IgnoreCase))
	{
		return false;
	}
	// Ambar's own folder is never part of the project.
	const FString Relative = WithSlash.RightChop(Context.Root.Len());
	return !Relative.StartsWith(TEXT(".ambar/"), ESearchCase::IgnoreCase);
}

FString AmbarCli::FindWorkspaceRoot(const FString& Dir)
{
	FString Current = NormalizePath(Dir);
	for (int32 Depth = 0; Depth < 64 && !Current.IsEmpty(); ++Depth)
	{
		if (FPaths::FileExists(Current / TEXT(".ambar/workspace.json")))
		{
			return Current.EndsWith(TEXT("/")) ? Current : Current + TEXT("/");
		}
		FString Parent = FPaths::GetPath(Current);
		if (Parent.IsEmpty() || Parent.Equals(Current, ESearchCase::IgnoreCase))
		{
			break;
		}
		Current = Parent;
	}
	return FString();
}

FString AmbarCli::FindExecutable(const FString& Override)
{
#if PLATFORM_WINDOWS
	const FString ExeName = TEXT("ambar.exe");
#else
	const FString ExeName = TEXT("ambar");
#endif
	if (!Override.IsEmpty())
	{
		const FString Candidate = NormalizePath(Override.TrimQuotes());
		if (FPaths::FileExists(Candidate))
		{
			return Candidate;
		}
		if (FPaths::FileExists(Candidate / ExeName))
		{
			return Candidate / ExeName;
		}
	}

	TArray<FString> Dirs;
	FPlatformMisc::GetEnvironmentVariable(TEXT("PATH")).ParseIntoArray(Dirs, FPlatformMisc::GetPathVarDelimiter(), true);
	const FString AmbarHome = FPlatformMisc::GetEnvironmentVariable(TEXT("AMBAR_HOME"));
	if (!AmbarHome.IsEmpty())
	{
		Dirs.Add(AmbarHome / TEXT("bin"));
	}
#if PLATFORM_WINDOWS
	const FString Home = FPlatformMisc::GetEnvironmentVariable(TEXT("USERPROFILE"));
#else
	const FString Home = FPlatformMisc::GetEnvironmentVariable(TEXT("HOME"));
#endif
	if (!Home.IsEmpty())
	{
		Dirs.Add(Home / TEXT(".ambar/bin"));
	}
	for (FString Dir : Dirs)
	{
		Dir = Dir.TrimStartAndEnd().TrimQuotes();
		if (Dir.IsEmpty())
		{
			continue;
		}
		const FString Candidate = Dir / ExeName;
		if (FPaths::FileExists(Candidate))
		{
			return NormalizePath(Candidate);
		}
	}
	return FString();
}

FAmbarCliResult AmbarCli::Run(const FAmbarContext& Context, const TArray<FString>& Args, const TArray<FString>& Paths, const std::atomic<bool>* Cancel)
{
	FAmbarCliResult Result;
	if (Context.Exe.IsEmpty())
	{
		Result.ErrorCode = TEXT("not_found");
		Result.ErrorMessage = TEXT("The ambar executable was not found.");
		Result.ErrorHint = TEXT("Install Ambar (it puts ambar in ~/.ambar/bin), or set the path to it in the Revision Control settings.");
		return Result;
	}

	FString Params = TEXT("--json");
	FString WorkDir;
	if (!Context.Root.IsEmpty())
	{
		WorkDir = NormalizePath(Context.Root);
		Params += TEXT(" -C ") + QuoteArg(WorkDir);
	}
	for (const FString& Arg : Args)
	{
		Params += TEXT(" ") + QuoteArg(Arg);
	}

	FString PathsFile;
	if (Paths.Num() > 0)
	{
		const FString TempDir = FPaths::ConvertRelativePathToFull(FPaths::ProjectIntermediateDir() / TEXT("Ambar"));
		IFileManager::Get().MakeDirectory(*TempDir, true);
		PathsFile = TempDir / FString::Printf(TEXT("paths-%s.txt"), *FGuid::NewGuid().ToString(EGuidFormats::Digits));
		FString Lines = FString::Join(Paths, TEXT("\n"));
		Lines += TEXT("\n");
		if (!FFileHelper::SaveStringToFile(Lines, *PathsFile, FFileHelper::EEncodingOptions::ForceUTF8WithoutBOM))
		{
			Result.ErrorCode = TEXT("internal");
			Result.ErrorMessage = FString::Printf(TEXT("Could not write the temporary file %s."), *PathsFile);
			return Result;
		}
		Params += TEXT(" --paths-from ") + QuoteArg(PathsFile);
	}

	UE_LOG(LogAmbarSourceControl, Verbose, TEXT("ambar %s"), *Params);

	void* OutRead = nullptr;
	void* OutWrite = nullptr;
	void* ErrRead = nullptr;
	void* ErrWrite = nullptr;
	FPlatformProcess::CreatePipe(OutRead, OutWrite);
	FPlatformProcess::CreatePipe(ErrRead, ErrWrite);

	FProcHandle Process = FPlatformProcess::CreateProc(*Context.Exe, *Params, false, true, true, nullptr, 0,
		WorkDir.IsEmpty() ? nullptr : *WorkDir, OutWrite, nullptr, ErrWrite);

	TArray<uint8> OutBytes;
	TArray<uint8> ErrBytes;
	if (Process.IsValid())
	{
		Result.bLaunched = true;
		for (;;)
		{
			const bool bRunning = FPlatformProcess::IsProcRunning(Process);
			Drain(OutRead, OutBytes);
			Drain(ErrRead, ErrBytes);
			if (!bRunning)
			{
				break;
			}
			if (Cancel && Cancel->load())
			{
				FPlatformProcess::TerminateProc(Process, true);
				Result.bCancelled = true;
				break;
			}
			FPlatformProcess::Sleep(0.002f);
		}
		Drain(OutRead, OutBytes);
		Drain(ErrRead, ErrBytes);
		FPlatformProcess::GetProcReturnCode(Process, &Result.ExitCode);
		FPlatformProcess::CloseProc(Process);
	}
	FPlatformProcess::ClosePipe(OutRead, OutWrite);
	FPlatformProcess::ClosePipe(ErrRead, ErrWrite);
	if (!PathsFile.IsEmpty())
	{
		IFileManager::Get().Delete(*PathsFile, false, true, true);
	}

	Result.StdErr = Utf8ToString(ErrBytes);
	if (!Result.bLaunched)
	{
		Result.ErrorCode = TEXT("internal");
		Result.ErrorMessage = FString::Printf(TEXT("Could not start %s."), *Context.Exe);
		return Result;
	}
	if (Result.bCancelled)
	{
		Result.ErrorCode = TEXT("cancelled");
		Result.ErrorMessage = TEXT("Cancelled.");
		return Result;
	}

	const FString StdOut = Utf8ToString(OutBytes);
	TSharedPtr<FJsonObject> Envelope = ParseEnvelope(StdOut);
	if (!Envelope.IsValid())
	{
		FString Tail = Result.StdErr.TrimStartAndEnd();
		if (Tail.IsEmpty())
		{
			Tail = StdOut.TrimStartAndEnd();
		}
		Result.ErrorCode = TEXT("internal");
		Result.ErrorMessage = FString::Printf(TEXT("ambar did not answer with JSON (exit code %d): %s"), Result.ExitCode, *Tail.Right(600));
		UE_LOG(LogAmbarSourceControl, Warning, TEXT("ambar %s: %s"), *Params, *Result.ErrorMessage);
		return Result;
	}

	Result.bOk = JsonBool(Envelope, TEXT("ok"));
	if (const TSharedPtr<FJsonValue>* Data = Envelope->Values.Find(TEXT("data")))
	{
		Result.Data = *Data;
	}
	if (!Result.bOk)
	{
		TSharedPtr<FJsonObject> Error = JsonObject(Envelope, TEXT("error"));
		Result.ErrorCode = JsonString(Error, TEXT("code"));
		Result.ErrorMessage = JsonString(Error, TEXT("message"));
		Result.ErrorHint = JsonString(Error, TEXT("hint"));
		for (const TSharedPtr<FJsonValue>& Value : JsonArray(Error, TEXT("paths")))
		{
			const TSharedPtr<FJsonObject> Problem = Value.IsValid() ? Value->AsObject() : nullptr;
			if (Problem.IsValid())
			{
				Result.ErrorPaths.Add({ JsonString(Problem, TEXT("path")), JsonString(Problem, TEXT("code")), JsonString(Problem, TEXT("message")) });
			}
		}
		UE_LOG(LogAmbarSourceControl, Verbose, TEXT("ambar %s failed: [%s] %s"), *Params, *Result.ErrorCode, *Result.ErrorMessage);
	}
	return Result;
}

EAmbarFileState AmbarCli::ParseFileState(const FString& Value)
{
	if (Value == TEXT("unchanged")) return EAmbarFileState::Unchanged;
	if (Value == TEXT("added")) return EAmbarFileState::Added;
	if (Value == TEXT("modified")) return EAmbarFileState::Modified;
	if (Value == TEXT("deleted")) return EAmbarFileState::Deleted;
	if (Value == TEXT("moved")) return EAmbarFileState::Moved;
	if (Value == TEXT("conflict")) return EAmbarFileState::Conflict;
	if (Value == TEXT("ignored")) return EAmbarFileState::Ignored;
	if (Value == TEXT("missing")) return EAmbarFileState::Missing;
	return EAmbarFileState::Unknown;
}

bool AmbarCli::ParseFileInfo(const FAmbarContext& Context, const TSharedPtr<FJsonObject>& Object, FAmbarFileStatus& Out)
{
	if (!Object.IsValid())
	{
		return false;
	}
	Out.Filename = Absolute(Context, JsonString(Object, TEXT("path")));
	if (Out.Filename.IsEmpty())
	{
		return false;
	}
	Out.State = ParseFileState(JsonString(Object, TEXT("state")));
	Out.bTracked = JsonBool(Object, TEXT("tracked"));
	Out.bLockable = JsonBool(Object, TEXT("lockable"));
	Out.bWritable = JsonBool(Object, TEXT("writable"), true);
	Out.HaveRev = JsonInt(Object, TEXT("have_rev"));
	Out.HeadRev = JsonInt(Object, TEXT("head_rev"));
	Out.bHeadDeleted = JsonBool(Object, TEXT("head_deleted"));
	Out.Size = JsonInt(Object, TEXT("size"));
	Out.Lock.Reset();
	if (TSharedPtr<FJsonObject> Lock = JsonObject(Object, TEXT("lock")))
	{
		FAmbarLock Parsed;
		ParseLock(Lock, Parsed);
		Out.Lock = Parsed;
	}
	const FString MovedFrom = JsonString(Object, TEXT("moved_from"));
	Out.MovedFrom = MovedFrom.IsEmpty() ? FString() : Absolute(Context, MovedFrom);
	Out.Warnings.Reset();
	for (const TSharedPtr<FJsonValue>& Value : JsonArray(Object, TEXT("warnings")))
	{
		FString Warning;
		if (Value.IsValid() && Value->TryGetString(Warning))
		{
			Out.Warnings.Add(Warning);
		}
	}
	return true;
}

bool AmbarCli::ParseChange(const TSharedPtr<FJsonObject>& Object, FAmbarChange& Out)
{
	if (!Object.IsValid())
	{
		return false;
	}
	Out.Change = JsonInt(Object, TEXT("change"));
	Out.User = JsonString(Object, TEXT("user"));
	Out.Agent = JsonString(Object, TEXT("agent"));
	Out.Message = JsonString(Object, TEXT("message"));
	Out.Time = JsonInt(Object, TEXT("time"));
	Out.Files = JsonInt(Object, TEXT("files"));
	return Out.Change > 0;
}

bool AmbarCli::ParseStatusReport(const FAmbarContext& Context, const TSharedPtr<FJsonObject>& Object, FAmbarStatusReport& Out)
{
	if (!Object.IsValid())
	{
		return false;
	}
	FAmbarContext Local = Context;
	const TSharedPtr<FJsonObject> Workspace = JsonObject(Object, TEXT("workspace"));
	const FString Root = JsonString(Workspace, TEXT("root"));
	if (!Root.IsEmpty())
	{
		Local.Root = NormalizePath(Root) + TEXT("/");
	}

	FAmbarWorkspaceSummary& Summary = Out.Summary;
	Summary.Root = Local.Root;
	Summary.WorkspaceId = JsonString(Workspace, TEXT("workspace"));
	Summary.ProjectName = JsonString(JsonObject(Workspace, TEXT("project")), TEXT("name"));
	Summary.Server = JsonString(Workspace, TEXT("server"));
	Summary.User = JsonString(Workspace, TEXT("user"));
	Summary.bOnline = JsonBool(Object, TEXT("online"));
	Summary.SyncedTo = JsonInt(Object, TEXT("synced_to"));
	Summary.Head = JsonInt(Object, TEXT("head"));
	Summary.NumConflicts = static_cast<int32>(JsonInt(Object, TEXT("conflicts")));
	Summary.IncomingTotal = JsonInt(Object, TEXT("incoming_total"));
	for (const TSharedPtr<FJsonValue>& Value : JsonArray(Object, TEXT("notes")))
	{
		FString Note;
		if (Value.IsValid() && Value->TryGetString(Note))
		{
			Summary.Notes.Add(Note);
		}
	}

	uint32 Signature = 0;
	for (const TCHAR* List : { TEXT("changes"), TEXT("checked_out") })
	{
		for (const TSharedPtr<FJsonValue>& Value : JsonArray(Object, List))
		{
			FAmbarFileStatus File;
			if (Value.IsValid() && ParseFileInfo(Local, Value->AsObject(), File))
			{
				if (File.Lock.IsSet())
				{
					Signature += HashCombine(GetTypeHash(File.Filename), GetTypeHash(File.Lock->User));
				}
				Out.Files.Add(MoveTemp(File));
			}
		}
	}
	Summary.NumChanges = JsonArray(Object, TEXT("changes")).Num();

	for (const TSharedPtr<FJsonValue>& Value : JsonArray(Object, TEXT("others")))
	{
		const TSharedPtr<FJsonObject> Lock = Value.IsValid() ? Value->AsObject() : nullptr;
		const FString Path = JsonString(Lock, TEXT("path"));
		if (Path.IsEmpty())
		{
			continue;
		}
		FAmbarLock Parsed;
		ParseLock(Lock, Parsed);
		Parsed.bMine = false;
		const FString Filename = Absolute(Local, Path);
		Signature += HashCombine(GetTypeHash(Filename), HashCombine(GetTypeHash(Parsed.User), GetTypeHash(JsonString(Lock, TEXT("workspace")))));
		Out.OtherLocks.Add(Filename, Parsed);
	}
	Summary.LockSignature = Signature;

	const TArray<TSharedPtr<FJsonValue>>& Incoming = JsonArray(Object, TEXT("incoming"));
	for (const TSharedPtr<FJsonValue>& Value : Incoming)
	{
		const TSharedPtr<FJsonObject> File = Value.IsValid() ? Value->AsObject() : nullptr;
		FAmbarIncoming Parsed;
		Parsed.Filename = Absolute(Local, JsonString(File, TEXT("path")));
		Parsed.bDeleted = JsonBool(File, TEXT("deleted"));
		Parsed.Rev = JsonInt(File, TEXT("rev"));
		if (!Parsed.Filename.IsEmpty())
		{
			Out.Incoming.Add(Parsed.Filename, Parsed);
		}
	}
	Out.bIncomingComplete = Summary.IncomingTotal <= Incoming.Num();
	return true;
}

#undef LOCTEXT_NAMESPACE
