// Copyright (c) Ambar contributors. MIT License.

#include "SAmbarSourceControlSettings.h"

#include "AmbarSourceControlProvider.h"
#include "Widgets/Input/SButton.h"
#include "Widgets/Input/SEditableTextBox.h"
#include "Widgets/Layout/SBox.h"
#include "Widgets/SBoxPanel.h"
#include "Widgets/Text/STextBlock.h"

#define LOCTEXT_NAMESPACE "AmbarSourceControl.Settings"

void SAmbarSourceControlSettings::Construct(const FArguments& InArgs, FAmbarSourceControlProvider* InProvider)
{
	Provider = InProvider;

	ChildSlot
	[
		SNew(SVerticalBox)
		+ SVerticalBox::Slot()
		.AutoHeight()
		.Padding(2.0f)
		[
			SNew(SHorizontalBox)
			+ SHorizontalBox::Slot()
			.FillWidth(1.0f)
			.VAlign(VAlign_Center)
			[
				SNew(STextBlock)
				.Text(LOCTEXT("ExecutableLabel", "Ambar executable"))
				.ToolTipText(LOCTEXT("ExecutableTip", "Leave empty to find ambar automatically: on PATH, then in ~/.ambar/bin."))
			]
			+ SHorizontalBox::Slot()
			.FillWidth(2.0f)
			[
				SNew(SEditableTextBox)
				.Text(FText::FromString(Provider->GetExecutableOverride()))
				.HintText(this, &SAmbarSourceControlSettings::GetExecutableHint)
				.ToolTipText(LOCTEXT("ExecutableBoxTip", "Full path to ambar (ambar.exe on Windows). Empty: automatic."))
				.OnTextCommitted(this, &SAmbarSourceControlSettings::OnExecutableCommitted)
			]
		]
		+ SVerticalBox::Slot().AutoHeight().Padding(2.0f)
		[
			MakeRow(LOCTEXT("WorkspaceLabel", "Workspace"), TAttribute<FText>(this, &SAmbarSourceControlSettings::GetWorkspaceText),
				LOCTEXT("WorkspaceTip", "The folder containing .ambar/. Found by looking upwards from the project folder."))
		]
		+ SVerticalBox::Slot().AutoHeight().Padding(2.0f)
		[
			MakeRow(LOCTEXT("ProjectLabel", "Project"), TAttribute<FText>(this, &SAmbarSourceControlSettings::GetProjectText), FText())
		]
		+ SVerticalBox::Slot().AutoHeight().Padding(2.0f)
		[
			MakeRow(LOCTEXT("ServerLabel", "Server"), TAttribute<FText>(this, &SAmbarSourceControlSettings::GetServerText), FText())
		]
		+ SVerticalBox::Slot().AutoHeight().Padding(2.0f)
		[
			MakeRow(LOCTEXT("UserLabel", "User"), TAttribute<FText>(this, &SAmbarSourceControlSettings::GetUserText), FText())
		]
		+ SVerticalBox::Slot().AutoHeight().Padding(2.0f)
		[
			MakeRow(LOCTEXT("StateLabel", "Status"), TAttribute<FText>(this, &SAmbarSourceControlSettings::GetStateText), FText())
		]
		+ SVerticalBox::Slot()
		.AutoHeight()
		.Padding(2.0f, 6.0f, 2.0f, 2.0f)
		.HAlign(HAlign_Left)
		[
			SNew(SButton)
			.Text(LOCTEXT("OpenAmbar", "Open Ambar"))
			.ToolTipText(LOCTEXT("OpenAmbarTip", "Opens the Ambar window (ambar ui): history, locks, invites, server and Tailscale setup."))
			.IsEnabled_Lambda([this]() { return !Provider->GetExecutable().IsEmpty(); })
			.OnClicked_Lambda([this]()
			{
				Provider->LaunchAmbarUi();
				return FReply::Handled();
			})
		]
	];
}

TSharedRef<SWidget> SAmbarSourceControlSettings::MakeRow(const FText& Label, const TAttribute<FText>& Value, const FText& Tooltip)
{
	return SNew(SHorizontalBox)
		+ SHorizontalBox::Slot()
		.FillWidth(1.0f)
		[
			SNew(STextBlock)
			.Text(Label)
			.ToolTipText(Tooltip)
		]
		+ SHorizontalBox::Slot()
		.FillWidth(2.0f)
		[
			SNew(STextBlock)
			.Text(Value)
			.AutoWrapText(true)
		];
}

FText SAmbarSourceControlSettings::GetExecutableHint() const
{
	const FString& Exe = Provider->GetExecutable();
	if (Exe.IsEmpty())
	{
		return LOCTEXT("ExeNotFound", "Not found: install Ambar or type its path");
	}
	return FText::Format(LOCTEXT("ExeAuto", "Automatic: {0}"), FText::FromString(Exe));
}

FText SAmbarSourceControlSettings::GetWorkspaceText() const
{
	const FString& Root = Provider->GetWorkspaceRoot();
	return Root.IsEmpty() ? LOCTEXT("NoWorkspace", "None: this project is not in an Ambar workspace") : FText::FromString(Root);
}

FText SAmbarSourceControlSettings::GetProjectText() const
{
	return FText::FromString(Provider->GetWorkspaceSummary().ProjectName);
}

FText SAmbarSourceControlSettings::GetServerText() const
{
	return FText::FromString(Provider->GetWorkspaceSummary().Server);
}

FText SAmbarSourceControlSettings::GetUserText() const
{
	return FText::FromString(Provider->GetWorkspaceSummary().User);
}

FText SAmbarSourceControlSettings::GetStateText() const
{
	return Provider->GetConnectionText();
}

void SAmbarSourceControlSettings::OnExecutableCommitted(const FText& Text, ETextCommit::Type CommitType)
{
	Provider->SetExecutableOverride(Text.ToString());
}

#undef LOCTEXT_NAMESPACE
