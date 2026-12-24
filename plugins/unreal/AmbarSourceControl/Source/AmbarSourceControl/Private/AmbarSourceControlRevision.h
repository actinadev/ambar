// Copyright (c) Ambar contributors. MIT License.

#pragma once

#include "CoreMinimal.h"
#include "AmbarCli.h"
#include "ISourceControlRevision.h"

/** One entry of a file's history: the change that touched it. */
class FAmbarSourceControlRevision : public ISourceControlRevision
{
public:
	FAmbarSourceControlRevision(const FAmbarContext& InContext, const FString& InFilename, const FAmbarChange& InChange, const FString& InAction, int64 InSize);

	/** Exports this revision with `ambar export` (cached in the user temp folder; copied to InOutFilename if one is given). */
	virtual bool Get(FString& InOutFilename, EConcurrency::Type InConcurrency = EConcurrency::Synchronous) const override;
	virtual bool GetAnnotated(TArray<FAnnotationLine>& OutLines) const override;
	virtual bool GetAnnotated(FString& InOutFilename) const override;
	virtual const FString& GetFilename() const override;
	virtual int32 GetRevisionNumber() const override;
	virtual const FString& GetRevision() const override;
	virtual const FString& GetDescription() const override;
	virtual const FString& GetUserName() const override;
	virtual const FString& GetClientSpec() const override;
	virtual const FString& GetAction() const override;
	virtual TSharedPtr<ISourceControlRevision, ESPMode::ThreadSafe> GetBranchSource() const override;
	virtual const FDateTime& GetDate() const override;
	virtual int32 GetCheckInIdentifier() const override;
	virtual int32 GetFileSize() const override;

private:
	FAmbarContext Context;
	FString Filename;
	int64 Change = 0;
	FString RevisionString;
	FString Description;
	FString UserName;
	FString ClientSpec;
	FString Action;
	FDateTime Date;
	int64 Size = 0;
};
