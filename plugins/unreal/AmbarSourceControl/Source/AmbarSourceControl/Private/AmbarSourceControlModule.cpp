// Copyright (c) Ambar contributors. MIT License.

#include "AmbarSourceControlProvider.h"
#include "Features/IModularFeatures.h"
#include "Modules/ModuleManager.h"

/** Registers the Ambar provider; the editor lists it under Revision Control. */
class FAmbarSourceControlModule : public IModuleInterface
{
public:
	virtual void StartupModule() override
	{
		IModularFeatures::Get().RegisterModularFeature("SourceControl", &Provider);
	}

	virtual void ShutdownModule() override
	{
		Provider.Close();
		IModularFeatures::Get().UnregisterModularFeature("SourceControl", &Provider);
	}

private:
	FAmbarSourceControlProvider Provider;
};

IMPLEMENT_MODULE(FAmbarSourceControlModule, AmbarSourceControl);
