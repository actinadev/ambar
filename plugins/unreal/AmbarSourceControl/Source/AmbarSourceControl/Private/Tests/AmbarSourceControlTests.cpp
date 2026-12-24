// Copyright (c) Ambar contributors. MIT License.

// Automation tests. Run them with
//   UnrealEditor-Cmd.exe <project> -ExecCmds="Automation RunTests Ambar; Quit" -unattended -nullrhi -nosplash -log
//
// Ambar.Cli.* always runs. Ambar.Provider.EndToEnd talks to a real server and is skipped unless
//   AMBAR_UE_TEST=1         the project is inside an Ambar workspace whose server is running
//   AMBAR_UE_TEST_WS2=dir   (optional) a second workspace of the same project, to test someone else's lock
// are set. It creates, submits and deletes files under Content/AmbarTest of the workspace.

#include "AmbarCli.h"
#include "AmbarSourceControlProvider.h"
#include "HAL/FileManager.h"
#include "HAL/PlatformMisc.h"
#include "HAL/PlatformProcess.h"
#include "HAL/PlatformTime.h"
#include "ISourceControlModule.h"
#include "ISourceControlProvider.h"
#include "ISourceControlRevision.h"
#include "Misc/AutomationTest.h"
#include "Misc/FileHelper.h"
#include "Misc/Guid.h"
#include "Misc/Paths.h"
#include "SourceControlOperations.h"

#if WITH_DEV_AUTOMATION_TESTS

IMPLEMENT_SIMPLE_AUTOMATION_TEST(FAmbarCliQuoteTest, "Ambar.Cli.Quoting", EAutomationTestFlags::EditorContext | EAutomationTestFlags::EngineFilter)

bool FAmbarCliQuoteTest::RunTest(const FString& Parameters)
{
	TestEqual(TEXT("plain"), AmbarCli::QuoteArg(TEXT("status")), FString(TEXT("status")));
	TestEqual(TEXT("empty"), AmbarCli::QuoteArg(TEXT("")), FString(TEXT("\"\"")));
	TestEqual(TEXT("space"), AmbarCli::QuoteArg(TEXT("a b")), FString(TEXT("\"a b\"")));
	TestEqual(TEXT("quote"), AmbarCli::QuoteArg(TEXT("say \"hi\"")), FString(TEXT("\"say \\\"hi\\\"\"")));
	TestEqual(TEXT("trailing backslash"), AmbarCli::QuoteArg(TEXT("C:\\My Dir\\")), FString(TEXT("\"C:\\My Dir\\\\\"")));
	TestEqual(TEXT("backslash before quote"), AmbarCli::QuoteArg(TEXT("a\\\"b c")), FString(TEXT("\"a\\\\\\\"b c\"")));

	FAmbarContext Context;
	Context.Root = TEXT("C:/Game/");
	TestEqual(TEXT("relative"), AmbarCli::ToRelative(Context, TEXT("C:/Game/Content/A.uasset")), FString(TEXT("Content/A.uasset")));
	TestEqual(TEXT("relative, other case"), AmbarCli::ToRelative(Context, TEXT("c:/game/Content/A.uasset")), FString(TEXT("Content/A.uasset")));
	TestEqual(TEXT("root"), AmbarCli::ToRelative(Context, TEXT("C:/Game")), FString());
	TestTrue(TEXT("inside"), AmbarCli::IsInWorkspace(Context, TEXT("C:/Game/Content/A.uasset")));
	TestFalse(TEXT("prefix is not inside"), AmbarCli::IsInWorkspace(Context, TEXT("C:/GameX/A.uasset")));
	TestFalse(TEXT(".ambar is not inside"), AmbarCli::IsInWorkspace(Context, TEXT("C:/Game/.ambar/state.db")));
	return true;
}

namespace AmbarTest
{
	FSourceControlStatePtr Refresh(ISourceControlProvider& Provider, const FString& File)
	{
		return Provider.GetState(File, EStateCacheUsage::ForceUpdate);
	}

	bool Run(ISourceControlProvider& Provider, const FSourceControlOperationRef& Operation, const FString& File)
	{
		return Provider.Execute(Operation, TArray<FString>{ File }, EConcurrency::Synchronous) == ECommandResult::Succeeded;
	}

	TArray<uint8> RandomBytes(int32 Size)
	{
		TArray<uint8> Bytes;
		Bytes.SetNumUninitialized(Size);
		for (uint8& Byte : Bytes)
		{
			Byte = static_cast<uint8>(FMath::RandRange(0, 255));
		}
		return Bytes;
	}
}

IMPLEMENT_SIMPLE_AUTOMATION_TEST(FAmbarEndToEndTest, "Ambar.Provider.EndToEnd", EAutomationTestFlags::EditorContext | EAutomationTestFlags::EngineFilter)

bool FAmbarEndToEndTest::RunTest(const FString& Parameters)
{
	using namespace AmbarTest;

	if (FPlatformMisc::GetEnvironmentVariable(TEXT("AMBAR_UE_TEST")) != TEXT("1"))
	{
		AddInfo(TEXT("Skipped: set AMBAR_UE_TEST=1 (and run inside an Ambar workspace with a running server) to run it."));
		return true;
	}

	ISourceControlModule& Module = ISourceControlModule::Get();
	Module.SetProvider(FAmbarSourceControlProvider::ProviderName);
	ISourceControlProvider& Provider = Module.GetProvider();
	if (!TestEqual(TEXT("provider"), Provider.GetName(), FAmbarSourceControlProvider::ProviderName))
	{
		return false;
	}
	FAmbarSourceControlProvider& Ambar = static_cast<FAmbarSourceControlProvider&>(Provider);

	// Connect.
	TSharedRef<FConnect, ESPMode::ThreadSafe> Connect = ISourceControlOperation::Create<FConnect>();
	if (!TestTrue(TEXT("connect succeeds"), Provider.Execute(Connect, EConcurrency::Synchronous) == ECommandResult::Succeeded))
	{
		AddError(Connect->GetErrorText().ToString());
		return false;
	}
	TestTrue(TEXT("available after connect"), Provider.IsAvailable());
	const FString Root = Ambar.GetWorkspaceRoot();
	AddInfo(FString::Printf(TEXT("Workspace %s, user %s, server %s"), *Root, *Ambar.GetWorkspaceSummary().User, *Ambar.GetWorkspaceSummary().Server));
	TestFalse(TEXT("user known"), Ambar.GetWorkspaceSummary().User.IsEmpty());

	// A file outside the workspace: unknown, and asking about it is not an error.
	{
		const FString Outside = FPaths::ConvertRelativePathToFull(FPaths::EngineDir() / TEXT("Config/BaseEngine.ini"));
		FSourceControlStatePtr State = Refresh(Provider, Outside);
		TestTrue(TEXT("outside: state exists"), State.IsValid());
		if (State.IsValid())
		{
			TestTrue(TEXT("outside: unknown"), State->IsUnknown());
			TestFalse(TEXT("outside: not controlled"), State->IsSourceControlled());
		}
		TestTrue(TEXT("outside: update status succeeds"), Run(Provider, ISourceControlOperation::Create<FUpdateStatus>(), Outside));
	}

	// A new lockable file.
	// Under the project's Content folder, which may be below the workspace root.
	const FString Dir = AmbarCli::NormalizePath(FPaths::ProjectContentDir() / TEXT("AmbarTest"));
	const FString File = Dir / FString::Printf(TEXT("T_%s.uasset"), *FGuid::NewGuid().ToString(EGuidFormats::Digits));
	const TArray<uint8> Original = RandomBytes(300 * 1024);
	TestTrue(TEXT("write new file"), FFileHelper::SaveArrayToFile(Original, *File));
	AddInfo(FString::Printf(TEXT("Test file %s"), *File));
	{
		FSourceControlStatePtr State = Refresh(Provider, File);
		TestTrue(TEXT("new: added"), State->IsAdded());
		TestTrue(TEXT("new: source controlled"), State->IsSourceControlled());
		TestTrue(TEXT("new: can check in"), State->CanCheckIn());
		TestTrue(TEXT("new: can edit"), State->CanEdit());
		TestFalse(TEXT("new: not checked out by others"), State->IsCheckedOutOther());
		TestTrue(TEXT("mark for add is a no-op success"), Run(Provider, ISourceControlOperation::Create<FMarkForAdd>(), File));
		State = Provider.GetState(File, EStateCacheUsage::Use);
		TestTrue(TEXT("still added after mark for add"), State->IsAdded());
	}

	// Submit.
	{
		TSharedRef<FCheckIn, ESPMode::ThreadSafe> CheckIn = ISourceControlOperation::Create<FCheckIn>();
		CheckIn->SetDescription(FText::FromString(TEXT("Unreal plugin test: add")));
		TestTrue(TEXT("submit succeeds"), Run(Provider, CheckIn, File));
		AddInfo(FString::Printf(TEXT("Submit said: %s"), *CheckIn->GetSuccessMessage().ToString()));
		TestTrue(TEXT("success message names the change"), CheckIn->GetSuccessMessage().ToString().Contains(TEXT("change")));
		FSourceControlStatePtr State = Refresh(Provider, File);
		TestFalse(TEXT("submitted: not added"), State->IsAdded());
		TestFalse(TEXT("submitted: not modified"), State->IsModified());
		TestTrue(TEXT("submitted: current"), State->IsCurrent());
		TestTrue(TEXT("submitted: can check out"), State->CanCheckout());
		TestFalse(TEXT("submitted: not checked out"), State->IsCheckedOut());
		TestFalse(TEXT("submitted: cannot edit"), State->CanEdit());
		TestTrue(TEXT("submitted: read-only on disk"), IFileManager::Get().IsReadOnly(*File));
	}

	// Check out and revert.
	{
		TestTrue(TEXT("checkout succeeds"), Run(Provider, ISourceControlOperation::Create<FCheckOut>(), File));
		FSourceControlStatePtr State = Provider.GetState(File, EStateCacheUsage::Use);
		TestTrue(TEXT("checked out"), State->IsCheckedOut());
		TestTrue(TEXT("checked out: can edit"), State->CanEdit());
		TestTrue(TEXT("checked out: can check in"), State->CanCheckIn());
		TestFalse(TEXT("checked out: cannot check out again"), State->CanCheckout());
		TestFalse(TEXT("checked out: writable"), IFileManager::Get().IsReadOnly(*File));

		TestTrue(TEXT("revert succeeds"), Run(Provider, ISourceControlOperation::Create<FRevert>(), File));
		State = Provider.GetState(File, EStateCacheUsage::Use);
		TestFalse(TEXT("reverted: not checked out"), State->IsCheckedOut());
		TestTrue(TEXT("reverted: read-only again"), IFileManager::Get().IsReadOnly(*File));
	}

	// Someone else's lock, taken by an AI agent in a second workspace.
	const FString Ws2 = FPlatformMisc::GetEnvironmentVariable(TEXT("AMBAR_UE_TEST_WS2"));
	if (!Ws2.IsEmpty())
	{
		FAmbarContext Other;
		Other.Exe = Ambar.GetExecutable();
		Other.Root = AmbarCli::NormalizePath(Ws2) + TEXT("/");
		const FString Relative = AmbarCli::ToRelative(FAmbarContext{ Other.Exe, Root }, File);
		FAmbarCliResult Synced = AmbarCli::Run(Other, { TEXT("sync") });
		TestTrue(TEXT("ws2: sync"), Synced.bOk);
		FAmbarCliResult Locked = AmbarCli::Run(Other, { TEXT("--agent"), TEXT("UETestBot"), TEXT("edit") }, { Relative });
		if (!TestTrue(TEXT("ws2: edit (lock) as an agent"), Locked.bOk))
		{
			AddError(Locked.DescribeError().ToString());
		}

		FSourceControlStatePtr State = Refresh(Provider, File);
		FString Who;
		TestTrue(TEXT("locked elsewhere: checked out by other"), State->IsCheckedOutOther(&Who));
		AddInfo(FString::Printf(TEXT("Checked out by: %s (display: %s)"), *Who, *State->GetDisplayName().ToString()));
		TestTrue(TEXT("who names the agent"), Who.Contains(TEXT("UETestBot")));
		TestFalse(TEXT("locked elsewhere: cannot check out"), State->CanCheckout());
		TestFalse(TEXT("locked elsewhere: cannot edit"), State->CanEdit());
		TSharedRef<FCheckOut, ESPMode::ThreadSafe> CheckOut = ISourceControlOperation::Create<FCheckOut>();
		TestFalse(TEXT("checkout of a locked file fails"), Run(Provider, CheckOut, File));
		TestTrue(TEXT("failed checkout explains why"), CheckOut->GetResultInfo().ErrorMessages.Num() > 0);

		FAmbarCliResult Released = AmbarCli::Run(Other, { TEXT("revert") }, { Relative });
		TestTrue(TEXT("ws2: revert releases the lock"), Released.bOk);
		State = Refresh(Provider, File);
		TestFalse(TEXT("released: not checked out by other"), State->IsCheckedOutOther());
		TestTrue(TEXT("released: can check out"), State->CanCheckout());
	}
	else
	{
		AddInfo(TEXT("AMBAR_UE_TEST_WS2 not set: skipped the lock-held-elsewhere part."));
	}

	// A second revision, then history and export of the first one.
	{
		TestTrue(TEXT("checkout for edit"), Run(Provider, ISourceControlOperation::Create<FCheckOut>(), File));
		const TArray<uint8> Changed = RandomBytes(200 * 1024);
		TestTrue(TEXT("modify"), FFileHelper::SaveArrayToFile(Changed, *File));
		FSourceControlStatePtr State = Refresh(Provider, File);
		TestTrue(TEXT("modified"), State->IsModified());
		TestTrue(TEXT("modified: still checked out"), State->IsCheckedOut());
		TSharedRef<FCheckIn, ESPMode::ThreadSafe> CheckIn = ISourceControlOperation::Create<FCheckIn>();
		CheckIn->SetDescription(FText::FromString(TEXT("Unreal plugin test: edit")));
		TestTrue(TEXT("submit edit"), Run(Provider, CheckIn, File));

		TSharedRef<FUpdateStatus, ESPMode::ThreadSafe> Update = ISourceControlOperation::Create<FUpdateStatus>();
		Update->SetUpdateHistory(true);
		TestTrue(TEXT("history update"), Run(Provider, Update, File));
		State = Provider.GetState(File, EStateCacheUsage::Use);
		TestEqual(TEXT("two revisions"), State->GetHistorySize(), 2);
		if (State->GetHistorySize() == 2)
		{
			TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> Newest = State->GetHistoryItem(0);
			TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> Oldest = State->GetHistoryItem(1);
			TestTrue(TEXT("newest first"), Newest->GetRevisionNumber() > Oldest->GetRevisionNumber());
			TestEqual(TEXT("description"), Newest->GetDescription(), FString(TEXT("Unreal plugin test: edit")));
			TestEqual(TEXT("current revision"), State->GetCurrentRevision().IsValid() ? State->GetCurrentRevision()->GetRevisionNumber() : -1, Newest->GetRevisionNumber());
			FString Exported;
			TestTrue(TEXT("export old revision"), Oldest->Get(Exported));
			TArray<uint8> Bytes;
			FFileHelper::LoadFileToArray(Bytes, *Exported);
			TestTrue(TEXT("old revision has the original bytes"), Bytes == Original);
			TestTrue(TEXT("export keeps the extension"), Exported.EndsWith(TEXT(".uasset")));
		}
	}

	// The asynchronous path: queued on the thread pool, finished by Tick on this thread.
	{
		bool bCalled = false;
		ECommandResult::Type AsyncResult = ECommandResult::Failed;
		const ECommandResult::Type Queued = Provider.Execute(ISourceControlOperation::Create<FUpdateStatus>(), TArray<FString>{ File }, EConcurrency::Asynchronous,
			FSourceControlOperationComplete::CreateLambda([&bCalled, &AsyncResult](const FSourceControlOperationRef&, ECommandResult::Type Result)
			{
				bCalled = true;
				AsyncResult = Result;
			}));
		TestTrue(TEXT("async: queued"), Queued == ECommandResult::Succeeded);
		const double Deadline = FPlatformTime::Seconds() + 60.0;
		while (!bCalled && FPlatformTime::Seconds() < Deadline)
		{
			Provider.Tick();
			FPlatformProcess::Sleep(0.01f);
		}
		TestTrue(TEXT("async: delegate called from Tick"), bCalled);
		TestTrue(TEXT("async: succeeded"), AsyncResult == ECommandResult::Succeeded);
	}

	// Delete and submit the deletion.
	{
		TestTrue(TEXT("delete succeeds"), Run(Provider, ISourceControlOperation::Create<FDelete>(), File));
		TestFalse(TEXT("deleted from disk"), FPaths::FileExists(File));
		FSourceControlStatePtr State = Provider.GetState(File, EStateCacheUsage::Use);
		TestTrue(TEXT("deleted state"), State->IsDeleted());
		TestTrue(TEXT("deleted: can check in"), State->CanCheckIn());
		TSharedRef<FCheckIn, ESPMode::ThreadSafe> CheckIn = ISourceControlOperation::Create<FCheckIn>();
		CheckIn->SetDescription(FText::FromString(TEXT("Unreal plugin test: delete")));
		TestTrue(TEXT("submit delete"), Run(Provider, CheckIn, File));
		State = Refresh(Provider, File);
		TestFalse(TEXT("gone: not deleted-pending"), State->IsDeleted());
		TestFalse(TEXT("gone: nothing to check in"), State->CanCheckIn());
	}

	// Sync of a directory and of everything.
	TestTrue(TEXT("sync directory"), Run(Provider, ISourceControlOperation::Create<FSync>(), Dir));
	TestTrue(TEXT("sync all"), Provider.Execute(ISourceControlOperation::Create<FSync>(), TArray<FString>(), EConcurrency::Synchronous) == ECommandResult::Succeeded);
	return true;
}

#endif // WITH_DEV_AUTOMATION_TESTS
