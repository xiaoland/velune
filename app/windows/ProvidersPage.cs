using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed class ProvidersPage : UserControl
{
    internal const string DefaultGateway = "default";

    internal readonly Core Core;
    internal readonly SettingsWindow Window;
    readonly Grid root = new();
    readonly SelectorBar tabs = new();
    readonly ContentControl shown = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch, VerticalContentAlignment = VerticalAlignment.Stretch };
    readonly Grid providerList;
    readonly ModelTemplatesList templateList;
    readonly ListView list = new() { SelectionMode = ListViewSelectionMode.Single, IsDoubleTapEnabled = true };
    readonly InfoBar notice = new() { Severity = InfoBarSeverity.Informational, IsClosable = true };
    readonly Button remove = Ui.IconButton("\uE738", L10n.Text("删除 AI 提供商"));
    readonly Button edit = new() { Content = L10n.Text("编辑…") };
    ProviderEditor? editor;
    ProviderSummary[] providers = [];
    internal ProtocolDescriptor[] Protocols { get; private set; } = [];
    internal ProviderTemplate[] Templates { get; private set; } = [];
    internal ModelTemplate[] ModelTemplates { get; private set; } = [];
    internal RuntimeInstance[] Runtimes { get; private set; } = [];
    internal RuntimeTypeDescriptor[] RuntimeTypes { get; private set; } = [];
    internal RuntimeTypeDescriptor[] ImportTypes { get; private set; } = [];
    internal UsageDisplay Usage { get; private set; } = UsageDisplay.Used;
    internal bool Busy { get; set; }

    internal ProvidersPage(Core core, SettingsWindow window)
    {
        Core = core;
        Window = window;
        var add = Ui.IconButton("\uE710", L10n.Text("添加 AI 提供商"));
        add.Click += (_, _) => Add();
        remove.Click += (_, _) => Delete();
        edit.Click += (_, _) => Edit(Chosen());
        list.SelectionChanged += (_, _) => ShowActions();
        list.DoubleTapped += (_, _) => Edit(Chosen());
        list.KeyDown += (_, e) =>
        {
            if (e.Key == Windows.System.VirtualKey.Enter && Chosen() != null)
            {
                e.Handled = true;
                Edit(Chosen());
            }
        };
        providerList = Ui.ListPage(L10n.Text("AI提供商"), notice, list, new[] { add, remove }, new[] { edit });
        templateList = new ModelTemplatesList(this);

        tabs.Items.Add(new SelectorBarItem { Text = L10n.Text("提供商"), IsSelected = true });
        tabs.Items.Add(new SelectorBarItem { Text = L10n.Text("模型模板") });
        tabs.Margin = new Thickness(16, 4, 16, 0);
        tabs.SelectionChanged += (_, _) => ShowTab();
        root.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        root.RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });
        root.Children.Add(tabs);
        Grid.SetRow(shown, 1);
        root.Children.Add(shown);
        Content = root;
        ShowTab();
        Reload();
    }

    void ShowTab()
    {
        if (editor != null)
        {
            return;
        }
        shown.Content = tabs.SelectedItem == tabs.Items[1] ? templateList : providerList;
    }

    ProviderSummary? Chosen() => list.SelectedIndex is var index and >= 0 && index < providers.Length ? providers[index] : null;

    void ShowActions()
    {
        remove.IsEnabled = Chosen() != null && !Busy;
        edit.IsEnabled = Chosen() != null;
    }

    internal async void Reload()
    {
        try
        {
            var (snapshot, all) = await Task.Run(() => (Core.Local.List(), VeluneBindingsMethods.ProviderTemplates()));
            Templates = all;
            Protocols = [.. snapshot.Protocols.Where(protocol => protocol.Supported)];
            ModelTemplates = snapshot.ModelTemplates;
            Runtimes = snapshot.RuntimeInstances;
            RuntimeTypes = snapshot.RuntimeTypes;
            ImportTypes = snapshot.ProviderImportTypes;
            Usage = snapshot.UsageDisplay;
            SetGateway(snapshot.Gateways);
            templateList.Show(ModelTemplates);
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("读取 AI 提供商"), problem);
        }
    }

    internal ProviderSummary[] SetGateway(GatewaySummary[] gateways)
    {
        var selected = Chosen()?.Id;
        providers = gateways.FirstOrDefault(gateway => gateway.Id == DefaultGateway)?.Providers ?? [];
        list.Items.Clear();
        foreach (var provider in providers)
        {
            var row = Ui.TwoLines(provider.Name, Summary(provider));
            row.Padding = new Thickness(4, 6, 4, 6);
            var item = new ListViewItem { Content = row };
            item.ContextFlyout = Ui.Menu(
                Ui.MenuItem(L10n.Text("编辑…"), () => Edit(provider)),
                Ui.MenuItem(L10n.Text("删除…"), () =>
                {
                    list.SelectedItem = item;
                    Delete();
                }));
            list.Items.Add(item);
        }
        list.SelectedIndex = Array.FindIndex(providers, provider => provider.Id == selected) is var index and >= 0
            ? index
            : Math.Min(list.SelectedIndex, providers.Length - 1);
        Ui.Placeholder(list, L10n.Text("还没有 AI 提供商。用＋从模板添加，或从代理导入。"));
        ShowActions();
        return providers;
    }

    static string Summary(ProviderSummary provider)
    {
        var parts = new List<string> { L10n.Text("{value} 个模型", provider.Models.Length) };
        if (provider.ExecutionBackend is ExecutionBackend.ClaudeCli)
        {
            parts.Add("Claude Code CLI");
        }
        else if (provider.ExecutionBackend is ExecutionBackend.AntigravityCli antigravity)
        {
            parts.Add(antigravity.SshDestination is { } destination ? L10n.Text("SSH {value}（需改用本机 agy）", destination) : L10n.Text("本机 agy 执行目标"));
        }
        else if (provider.Endpoint.Length > 0)
        {
            parts.Add(provider.Endpoint);
        }
        if (provider.AuthenticationSource != ProviderAuthenticationSource.None && !provider.Authentication.Configured)
        {
            parts.Add(provider.Authentication.Method == AuthenticationMethod.OAuth ? L10n.Text("未登录") : L10n.Text("未配置认证"));
        }
        return string.Join(" · ", parts);
    }

    internal string ProtocolName(Protocol protocol) =>
        Protocols.FirstOrDefault(descriptor => descriptor.Id == protocol)?.Name ?? L10n.Text("协议 {value}", protocol);

    async void Add()
    {
        if (Protocols.Length == 0 || Busy)
        {
            return;
        }
        switch (await ProviderFlows.ChooseTemplate(this))
        {
            case ProviderFlows.Choice.Template { Chosen: var template }:
                Open(new ProviderEditor(this, null, template));
                break;
            case ProviderFlows.Choice.Import:
                await ProviderFlows.Import(this);
                break;
        }
    }

    internal async void EditProvider(string providerID)
    {
        if (editor != null)
        {
            return;
        }
        try
        {
            var snapshot = await Task.Run(() => Core.Local.List());
            if (SetGateway(snapshot.Gateways).FirstOrDefault(provider => provider.Id == providerID) is { } found && editor == null)
            {
                tabs.SelectedItem = tabs.Items[0];
                Edit(found);
            }
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("读取 AI 提供商"), problem);
        }
    }

    void Edit(ProviderSummary? existing)
    {
        if (existing != null)
        {
            Open(new ProviderEditor(this, existing, null));
        }
    }

    void Open(ProviderEditor opened)
    {
        editor = opened;
        tabs.Visibility = Visibility.Collapsed;
        shown.Content = opened;
    }

    internal void Close()
    {
        editor = null;
        tabs.Visibility = Visibility.Visible;
        ShowTab();
        Reload();
    }

    async void Delete()
    {
        if (Chosen() is not { } provider || Busy)
        {
            return;
        }
        var message = L10n.Text("删除「{value}」及其模型配置。使用这些模型的代理需要重新选择模型；原代理文件与会话保留。", provider.Name);
        if (!await Ui.Confirm(Window, L10n.Text("删除 AI 提供商？"), message, L10n.Text("删除")))
        {
            return;
        }
        Busy = true;
        ShowActions();
        try
        {
            SetGateway((await Task.Run(() => Core.Local.DeleteProvider(DefaultGateway, provider.Id))).Gateways);
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("删除提供商「{value}」", provider.Name), problem);
        }
        Busy = false;
        ShowActions();
    }

    internal void ShowNotice(string message) => Ui.Show(notice, message);

    internal void SetModelTemplates(ModelTemplate[] saved)
    {
        ModelTemplates = saved;
        templateList.Show(saved);
    }
}
