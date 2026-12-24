// Copyright (c) Ambar contributors. MIT License.

using UnrealBuildTool;

public class AmbarSourceControl : ModuleRules
{
	public AmbarSourceControl(ReadOnlyTargetRules Target) : base(Target)
	{
		PCHUsage = ModuleRules.PCHUsageMode.UseExplicitOrSharedPCHs;

		PrivateDependencyModuleNames.AddRange(new string[]
		{
			"Core",
			"CoreUObject",
			"Json",
			"Slate",
			"SlateCore",
			"InputCore",
			"SourceControl",
		});
	}
}
