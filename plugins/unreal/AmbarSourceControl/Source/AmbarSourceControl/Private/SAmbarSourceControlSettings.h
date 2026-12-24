// Copyright (c) Ambar contributors. MIT License.

#pragma once

#include "CoreMinimal.h"
#include "Widgets/DeclarativeSyntaxSupport.h"
#include "Widgets/SCompoundWidget.h"

class FAmbarSourceControlProvider;

/** Shown in "Connect to Revision Control" when Ambar is selected. */
class SAmbarSourceControlSettings : public SCompoundWidget
{
public:
	SLATE_BEGIN_ARGS(SAmbarSourceControlSettings) {}
	SLATE_END_ARGS()

	void Construct(const FArguments& InArgs, FAmbarSourceControlProvider* InProvider);

private:
	TSharedRef<SWidget> MakeRow(const FText& Label, const TAttribute<FText>& Value, const FText& Tooltip);
	FText GetExecutableHint() const;
	FText GetWorkspaceText() const;
	FText GetProjectText() const;
	FText GetServerText() const;
	FText GetUserText() const;
	FText GetStateText() const;
	void OnExecutableCommitted(const FText& Text, ETextCommit::Type CommitType);

	FAmbarSourceControlProvider* Provider = nullptr;
};
