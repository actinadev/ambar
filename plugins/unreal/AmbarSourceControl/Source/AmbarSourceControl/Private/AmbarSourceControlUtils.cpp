// Copyright (c) Ambar contributors. MIT License.

#include "AmbarSourceControlUtils.h"

#include "Async/Async.h"
#include "Framework/Application/SlateApplication.h"
#include "HAL/PlatformProcess.h"
#include "Misc/App.h"
#include "ScopedSourceControlProgress.h"

#define LOCTEXT_NAMESPACE "AmbarSourceControl"

FString AmbarText::UserWithAgent(const FString& User, const FString& Agent)
{
	if (Agent.IsEmpty())
	{
		return User;
	}
	return FText::Format(LOCTEXT("UserViaAgent", "{0} via AI agent {1}"), FText::FromString(User), FText::FromString(Agent)).ToString();
}

FString AmbarText::LockHolder(const FAmbarLock& Lock)
{
	const FString Who = UserWithAgent(Lock.User, Lock.Agent);
	if (Lock.Device.IsEmpty())
	{
		return Who;
	}
	return FText::Format(LOCTEXT("UserOnDevice", "{0} (on {1})"), FText::FromString(Who), FText::FromString(Lock.Device)).ToString();
}

bool AmbarRun::CanShowDialogs()
{
	return IsInGameThread()
		&& GIsEditor
		&& !FApp::IsUnattended()
		&& !IsRunningCommandlet()
		&& !GIsAutomationTesting
		&& FSlateApplication::IsInitialized();
}

FAmbarCliResult AmbarRun::WithProgress(const FText& Text, TFunction<FAmbarCliResult(const std::atomic<bool>*)> Work)
{
	if (!CanShowDialogs())
	{
		return Work(nullptr);
	}
	TSharedRef<std::atomic<bool>, ESPMode::ThreadSafe> Cancel = MakeShared<std::atomic<bool>, ESPMode::ThreadSafe>(false);
	TFuture<FAmbarCliResult> Future = Async(EAsyncExecution::ThreadPool, [Work = MoveTemp(Work), Cancel]()
	{
		return Work(&Cancel.Get());
	});
	{
		FScopedSourceControlProgress Progress(Text, FSimpleDelegate::CreateLambda([Cancel]() { Cancel->store(true); }));
		while (!Future.IsReady())
		{
			Progress.Tick();
			FPlatformProcess::Sleep(0.01f);
		}
	}
	return Future.Get();
}

#undef LOCTEXT_NAMESPACE
