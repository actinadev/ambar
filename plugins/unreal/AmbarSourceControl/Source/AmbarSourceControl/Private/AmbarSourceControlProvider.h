// Copyright (c) Ambar contributors. MIT License.

#pragma once

#include "CoreMinimal.h"
#include "AmbarCli.h"
#include "AmbarSourceControlState.h"
#include "ISourceControlProvider.h"
#include "Misc/EngineVersionComparison.h"

class FAmbarSourceControlCommand;

/**
 * Revision control provider that drives the `ambar` command line tool (`--json`).
 *
 * Asynchronous operations run on the thread pool and are applied to the state cache in Tick on the game
 * thread. Synchronous ones run on a worker too while a cancellable progress window is shown, or inline
 * when there is no UI (commandlets, -unattended, automation).
 */
class FAmbarSourceControlProvider : public ISourceControlProvider
{
public:
	static const FName ProviderName;

	FAmbarSourceControlProvider();
	virtual ~FAmbarSourceControlProvider() override;

	// ISourceControlProvider
	virtual void Init(bool bForceConnection = true) override;
	virtual void Close() override;
	virtual const FName& GetName() const override;
	virtual FText GetStatusText() const override;
	virtual TMap<EStatus, FString> GetStatus() const override;
	virtual bool IsEnabled() const override;
	virtual bool IsAvailable() const override;
	virtual bool QueryStateBranchConfig(const FString& ConfigSrc, const FString& ConfigDest) override { return false; }
	virtual void RegisterStateBranches(const TArray<FString>& BranchNames, const FString& ContentRoot) override {}
	virtual int32 GetStateBranchIndex(const FString& BranchName) const override { return INDEX_NONE; }
	virtual bool GetStateBranchAtIndex(int32 BranchIndex, FString& OutBranchName) const override { return false; }
	virtual ECommandResult::Type GetState(const TArray<FString>& InFiles, TArray<FSourceControlStateRef>& OutState, EStateCacheUsage::Type InStateCacheUsage) override;
	virtual ECommandResult::Type GetState(const TArray<FSourceControlChangelistRef>& InChangelists, TArray<FSourceControlChangelistStateRef>& OutState, EStateCacheUsage::Type InStateCacheUsage) override;
	virtual TArray<FSourceControlStateRef> GetCachedStateByPredicate(TFunctionRef<bool(const FSourceControlStateRef&)> Predicate) const override;
	virtual FDelegateHandle RegisterSourceControlStateChanged_Handle(const FSourceControlStateChanged::FDelegate& SourceControlStateChanged) override;
	virtual void UnregisterSourceControlStateChanged_Handle(FDelegateHandle Handle) override;
	virtual ECommandResult::Type Execute(const FSourceControlOperationRef& InOperation, FSourceControlChangelistPtr InChangelist, const TArray<FString>& InFiles,
		EConcurrency::Type InConcurrency = EConcurrency::Synchronous, const FSourceControlOperationComplete& InOperationCompleteDelegate = FSourceControlOperationComplete()) override;
	virtual bool CanExecuteOperation(const FSourceControlOperationRef& InOperation) const override;
	virtual bool CanCancelOperation(const FSourceControlOperationRef& InOperation) const override;
	virtual void CancelOperation(const FSourceControlOperationRef& InOperation) override;
	virtual TArray<TSharedRef<class ISourceControlLabel>> GetLabels(const FString& InMatchingSpec) const override;
	virtual TArray<FSourceControlChangelistRef> GetChangelists(EStateCacheUsage::Type InStateCacheUsage) override;
	virtual bool UsesLocalReadOnlyState() const override { return true; }
	virtual bool UsesChangelists() const override { return false; }
	virtual bool UsesUncontrolledChangelists() const override { return false; }
	virtual bool UsesCheckout() const override { return true; }
	virtual bool UsesFileRevisions() const override { return true; }
	virtual bool UsesSnapshots() const override { return false; }
	virtual bool UsesSoftRevertOnDelete() const override { return false; }
	virtual bool AllowsDiffAgainstDepot() const override { return true; }
#if UE_VERSION_OLDER_THAN(5, 8, 0)
	virtual TOptional<bool> IsAtLatestRevision() const override;
	virtual TOptional<int> GetNumLocalChanges() const override;
#else
	virtual TOptional<bool> HasChangesToSync() const override;
	virtual TOptional<bool> HasChangesToCheckIn() const override;
#endif
	virtual void Tick() override;
	virtual TSharedRef<class SWidget> MakeSettingsWidget() const override;

	// Used by the settings widget and the tests.

	/** The path typed in the settings ("" = automatic). */
	const FString& GetExecutableOverride() const { return ExecutableOverride; }
	void SetExecutableOverride(const FString& Path);
	/** The executable that will be run, or "" when none was found. */
	const FString& GetExecutable() const { return Context.Exe; }
	/** Workspace root ('/'-terminated), or "" when the project is not in an Ambar workspace. */
	const FString& GetWorkspaceRoot() const { return Context.Root; }
	const FAmbarWorkspaceSummary& GetWorkspaceSummary() const { return Summary; }
	bool HasConnected() const { return bConnected; }
	FText GetConnectionText() const;
	/** Opens the Ambar window (`ambar ui`) for this workspace. */
	void LaunchAmbarUi() const;
	/** Seconds between background refreshes while the editor has focus; 0 disables them. */
	float GetRefreshInterval() const { return RefreshIntervalSeconds; }

private:
	/** Finds the executable and the workspace again (cheap: a few file checks). */
	void Rediscover();
	FAmbarSourceControlStateRef FindOrAddState(const FString& Filename);
	ECommandResult::Type Queue(FAmbarSourceControlCommand* Command);
	ECommandResult::Type RunSynchronously(FAmbarSourceControlCommand* Command);
	/** Applies results on the game thread and calls the operation's delegate. */
	ECommandResult::Type Finish(FAmbarSourceControlCommand* Command);
	bool ApplyStatus(const FAmbarFileStatus& Status, const FDateTime& Now);
	bool ApplyScope(const struct FAmbarStatusScope& Scope, const FDateTime& Now);
	void ApplyHistory(const FString& Filename, const TArray<FAmbarChange>& Changes);
	void ApplyWorkspace(const FAmbarWorkspaceSummary& NewSummary);
	/** Background refresh: a full status now and then, and exact states of cached files when something moved. */
	void TickBackgroundRefresh();
	void QueueCacheRefresh();
	void LoadSettings();
	void SaveSettings() const;

	FAmbarContext Context;
	FString ExecutableOverride;
	float RefreshIntervalSeconds = 30.f;

	bool bConnected = false;
	bool bConnectAttempted = false;
	FText LastError;
	FAmbarWorkspaceSummary Summary;
	bool bHaveSummary = false;

	TMap<FString, FAmbarSourceControlStateRef> StateCache;
	TArray<FAmbarSourceControlCommand*> CommandQueue;
	FSourceControlStateChanged OnSourceControlStateChanged;

	double LastPollTime = 0.0;
	bool bPollInFlight = false;
	bool bCacheRefreshInFlight = false;
};
