// Copyright (c) Ambar contributors. MIT License.

#include "AmbarSourceControlRevision.h"

#include "AmbarSourceControlUtils.h"
#include "Async/Async.h"
#include "HAL/FileManager.h"
#include "HAL/PlatformProcess.h"
#include "Misc/Paths.h"

#define LOCTEXT_NAMESPACE "AmbarSourceControl"

FAmbarSourceControlRevision::FAmbarSourceControlRevision(const FAmbarContext& InContext, const FString& InFilename, const FAmbarChange& InChange, const FString& InAction, int64 InSize)
	: Context(InContext)
	, Filename(InFilename)
	, Change(InChange.Change)
	, RevisionString(FString::Printf(TEXT("%lld"), InChange.Change))
	, Description(InChange.Message)
	, UserName(AmbarText::UserWithAgent(InChange.User, InChange.Agent))
	, Action(InAction)
	, Date(FDateTime::FromUnixTimestamp(InChange.Time))
	, Size(InSize)
{
}

bool FAmbarSourceControlRevision::Get(FString& InOutFilename, EConcurrency::Type InConcurrency) const
{
	// Revisions are exported to a cache outside the workspace: they never change, and Ambar would otherwise
	// treat a file written inside the workspace as a local change. Keep the extension: the editor loads
	// .uasset/.umap revisions as packages for diffing.
	const FString CacheDir = AmbarCli::NormalizePath(FString(FPlatformProcess::UserTempDir()) / TEXT("Ambar/Revisions"));
	const FString Cached = CacheDir / FString::Printf(TEXT("%s-r%lld-%08x%s"), *FPaths::GetBaseFilename(Filename), Change,
		GetTypeHash(Filename.ToLower()), *FPaths::GetExtension(Filename, true));

	if (!FPaths::FileExists(Cached))
	{
		IFileManager::Get().MakeDirectory(*CacheDir, true);
		const FString Partial = Cached + TEXT(".part");
		const TArray<FString> Args = {
			TEXT("export"), AmbarCli::ToRelative(Context, Filename),
			TEXT("--change"), RevisionString,
			TEXT("--out"), Partial,
		};
		const FAmbarContext RunContext = Context;
		const FAmbarCliResult Result = AmbarRun::WithProgress(
			FText::Format(LOCTEXT("Exporting", "Getting revision {0} of {1}..."), FText::FromString(RevisionString), FText::FromString(FPaths::GetCleanFilename(Filename))),
			[RunContext, Args](const std::atomic<bool>* Cancel) { return AmbarCli::Run(RunContext, Args, TArray<FString>(), Cancel); });
		if (!Result.bOk || !IFileManager::Get().Move(*Cached, *Partial, true, true))
		{
			IFileManager::Get().Delete(*Partial, false, true, true);
			UE_LOG(LogAmbarSourceControl, Warning, TEXT("Could not export %s at change %s: %s"), *Filename, *RevisionString,
				Result.bOk ? TEXT("could not move the exported file into place") : *Result.DescribeError().ToString());
			return false;
		}
	}

	if (InOutFilename.IsEmpty())
	{
		InOutFilename = Cached;
		return true;
	}
	InOutFilename = AmbarCli::NormalizePath(InOutFilename);
	return InOutFilename.Equals(Cached, ESearchCase::IgnoreCase)
		|| IFileManager::Get().Copy(*InOutFilename, *Cached, true, true) == COPY_OK;
}

bool FAmbarSourceControlRevision::GetAnnotated(TArray<FAnnotationLine>& OutLines) const
{
	return false;
}

bool FAmbarSourceControlRevision::GetAnnotated(FString& InOutFilename) const
{
	return false;
}

const FString& FAmbarSourceControlRevision::GetFilename() const
{
	return Filename;
}

int32 FAmbarSourceControlRevision::GetRevisionNumber() const
{
	return static_cast<int32>(Change);
}

const FString& FAmbarSourceControlRevision::GetRevision() const
{
	return RevisionString;
}

const FString& FAmbarSourceControlRevision::GetDescription() const
{
	return Description;
}

const FString& FAmbarSourceControlRevision::GetUserName() const
{
	return UserName;
}

const FString& FAmbarSourceControlRevision::GetClientSpec() const
{
	return ClientSpec;
}

const FString& FAmbarSourceControlRevision::GetAction() const
{
	return Action;
}

TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> FAmbarSourceControlRevision::GetBranchSource() const
{
	return nullptr;
}

const FDateTime& FAmbarSourceControlRevision::GetDate() const
{
	return Date;
}

int32 FAmbarSourceControlRevision::GetCheckInIdentifier() const
{
	return static_cast<int32>(Change);
}

int32 FAmbarSourceControlRevision::GetFileSize() const
{
	return static_cast<int32>(FMath::Min<int64>(Size, MAX_int32));
}

#undef LOCTEXT_NAMESPACE
