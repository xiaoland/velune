using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed class RoutesPage : UserControl
{
    internal readonly Core Core;
    internal readonly SettingsWindow Window;
    internal readonly Action<string> EditProvider;
    readonly ContentControl shown = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch, VerticalContentAlignment = VerticalAlignment.Stretch };
    readonly Grid routeList;
    readonly ListView list = new() { SelectionMode = ListViewSelectionMode.Single, IsDoubleTapEnabled = true };
    readonly Button remove = Ui.IconButton("\uE738", L10n.Text("删除模型路由"));
    readonly Button edit = new() { Content = L10n.Text("编辑…") };
    RouteEditor? editor;
    ModelRoute[] routes = [];
    internal ProviderSummary[] Providers { get; private set; } = [];
    internal UsageDisplay Usage { get; private set; } = UsageDisplay.Used;

    internal RoutesPage(Core core, SettingsWindow window, Action<string> editProvider)
    {
        Core = core;
        Window = window;
        EditProvider = editProvider;
        var add = Ui.IconButton("\uE710", L10n.Text("添加模型路由"));
        add.Click += (_, _) => Open(null);
        remove.Click += (_, _) => Delete();
        edit.Click += (_, _) => Open(Chosen());
        list.SelectionChanged += (_, _) => ShowActions();
        list.DoubleTapped += (_, _) => Open(Chosen());
        list.KeyDown += (_, e) =>
        {
            if (e.Key == Windows.System.VirtualKey.Enter && Chosen() != null)
            {
                e.Handled = true;
                Open(Chosen());
            }
        };
        routeList = Ui.ListPage(L10n.Text("模型路由"), null, list, new[] { add, remove }, new[] { edit });
        shown.Content = routeList;
        Content = shown;
        Reload();
    }

    ModelRoute? Chosen() => list.SelectedIndex is var index and >= 0 && index < routes.Length ? routes[index] : null;

    void ShowActions()
    {
        remove.IsEnabled = Chosen() != null;
        edit.IsEnabled = Chosen() != null;
    }

    internal async void Reload()
    {
        try
        {
            var snapshot = await Task.Run(() => Core.Local.List());
            Usage = snapshot.UsageDisplay;
            SetGateway(snapshot.Gateways);
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("读取模型路由"), problem);
        }
    }

    internal void SetGateway(GatewaySummary[] gateways)
    {
        var gateway = gateways.FirstOrDefault(candidate => candidate.Id == ProvidersPage.DefaultGateway);
        Providers = gateway?.Providers ?? [];
        var selected = Chosen()?.RecordKey;
        routes = gateway?.Routes ?? [];
        list.Items.Clear();
        foreach (var route in routes)
        {
            var row = Ui.TwoLines(route.Name, Summary(route));
            row.Padding = new Thickness(4, 6, 4, 6);
            var item = new ListViewItem { Content = row };
            item.ContextFlyout = Ui.Menu(
                Ui.MenuItem(L10n.Text("编辑…"), () => Open(route)),
                Ui.MenuItem(L10n.Text("删除…"), () =>
                {
                    list.SelectedItem = item;
                    Delete();
                }));
            list.Items.Add(item);
        }
        list.SelectedIndex = Array.FindIndex(routes, route => route.RecordKey == selected) is var index and >= 0
            ? index
            : Math.Min(list.SelectedIndex, routes.Length - 1);
        Ui.Placeholder(list, L10n.Text("还没有模型路由。用＋把多个提供商模型组成一个路由，按策略选择并在失败时切换。"));
        ShowActions();
        editor?.ProvidersChanged();
    }

    static string Summary(ModelRoute route) =>
        string.Join(" · ", new[] { StrategyName(route.Strategy), L10n.Text("{value} 个成员", route.Members.Length), route.Sticky == true ? L10n.Text("会话保持") : "" }.Where(part => part.Length > 0));

    internal static string StrategyName(RoutingStrategy strategy) => strategy switch
    {
        RoutingStrategy.Smart => L10n.Text("智能"),
        RoutingStrategy.Order => L10n.Text("顺序"),
        RoutingStrategy.Rotate => L10n.Text("轮询"),
        _ => L10n.Text("权重"),
    };

    internal (ProviderSummary Provider, ProviderModel Model)? Member(string key)
    {
        foreach (var provider in Providers)
        {
            if (provider.Models.FirstOrDefault(model => model.RecordKey == key) is { } model)
            {
                return (provider, model);
            }
        }
        return null;
    }

    void Open(ModelRoute? route)
    {
        if (editor != null)
        {
            return;
        }
        editor = new RouteEditor(this, route);
        shown.Content = editor;
    }

    internal void Close()
    {
        editor = null;
        shown.Content = routeList;
        Reload();
    }

    async void Delete()
    {
        if (Chosen() is not { } route
            || !await Ui.Confirm(Window, L10n.Text("删除模型路由？"), L10n.Text("删除路由「{value}」。选用它的会话需要重新选择模型；成员提供商与模型保留。", route.Name), L10n.Text("删除")))
        {
            return;
        }
        try
        {
            SetGateway((await Task.Run(() => Core.Local.DeleteModelRoute(ProvidersPage.DefaultGateway, route.RecordKey))).Gateways);
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("删除模型路由「{value}」", route.Name), problem);
        }
    }
}
