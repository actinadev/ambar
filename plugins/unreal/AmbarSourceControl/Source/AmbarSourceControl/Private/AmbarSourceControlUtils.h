// Copyright (c) Ambar contributors. MIT License.

#pragma once

#include "CoreMinimal.h"
#include "AmbarCli.h"
#include "Templates/Function.h"

namespace AmbarText
{
	/** "ayse", or "ayse via AI agent Claude". */
	FString UserWithAgent(const FString& User, const FString& Agent);

	/** Who holds a lock, for "checked out by ...": user, agent and computer. */
	FString LockHolder(const FAmbarLock& Lock);
}

namespace AmbarRun
{
	/** True when a modal progress window may be shown: game thread, interactive editor, not unattended. */
	bool CanShowDialogs();

	/**
	 * Runs Work and waits for it. With dialogs allowed, Work runs on the thread pool while a cancellable
	 * progress window keeps the editor responsive; otherwise it runs right here.
	 */
	FAmbarCliResult WithProgress(const FText& Text, TFunction<FAmbarCliResult(const std::atomic<bool>*)> Work);
}
