namespace Velune;

sealed record HarnessCatalog(AgentRuntimeSummary[] Environments, AgentHarnessSummary[] Harnesses, RuntimeTypeDescriptor[] Types)
{
    public static readonly HarnessCatalog Empty = new([], [], []);

    public static HarnessCatalog Read(VeluneApplication application)
    {
        var environments = application.ListAgentRuntimes();
        var harnesses = application.ListAgentHarnesses();
        return new(environments, harnesses.Harnesses, harnesses.HarnessTypes);
    }

    public RuntimeInstance[] Instances() =>
        [.. Harnesses.Select(harness => new RuntimeInstance(harness.Id, harness.Name, harness.TypeId,
            harness.GatewayId, harness.Settings, harness.Enabled))];

    public AgentHarnessBindingSummary.Bound? Binding(string harnessId) =>
        Harnesses.FirstOrDefault(harness => harness.Id == harnessId)?.RuntimeBinding as AgentHarnessBindingSummary.Bound;

    public AgentRuntimeSummary? Environment(string harnessId) =>
        Binding(harnessId) is { } binding ? Environments.FirstOrDefault(runtime => runtime.Id == binding.RuntimeId) : null;

    public bool UsesLocalPaths(Device device, string harnessId) =>
        device.IsLocal && Environment(harnessId) is { BuiltIn: true, Kind: RuntimeEnvironmentKind.Local };
}
