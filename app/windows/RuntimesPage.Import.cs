using System.Threading;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed partial class RuntimesPage
{
    enum ImportScan { Scanning, Failed, Ready }

    static ContentDialog ImportDialog(string title, StackPanel panel, string primary = "", string? close = null) => new()
    {
        Title = title,
        Content = new ScrollViewer { Content = panel, Padding = new Thickness(0, 0, 16, 0), MaxHeight = 460 },
        PrimaryButtonText = primary,
        CloseButtonText = close ?? L10n.Text("取消"),
        DefaultButton = ContentDialogButton.Primary,
    };

    static Expander ImportDetails(string title, UIElement content) => new()
    {
        Header = title,
        Content = content,
        HorizontalAlignment = HorizontalAlignment.Stretch,
        HorizontalContentAlignment = HorizontalAlignment.Stretch,
    };

    async void Import()
    {
        if (!ready || busy) return;
        var device = window.ConfigurationDevice;
        string? previousEnvironment = null;
        try
        {
            do
            {
                var environments = catalog.Environments
                    .Where(runtime => runtime.Capabilities.ProcessExecution || runtime.Kind == RuntimeEnvironmentKind.CohubRuntime).ToArray();
                var choice = new ComboBox { HorizontalAlignment = HorizontalAlignment.Stretch };
                Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(choice, L10n.Text("运行环境"));
                foreach (var environment in environments) choice.Items.Add(environment.DisplayName());
                choice.SelectedIndex = Array.FindIndex(environments, runtime => runtime.Id == previousEnvironment);
                if (choice.SelectedIndex < 0) choice.SelectedIndex = Array.FindIndex(environments, runtime => runtime.BuiltIn);
                if (choice.SelectedIndex < 0 && environments.Length > 0) choice.SelectedIndex = 0;
                var hint = Ui.Muted("");
                var panel = new StackPanel { Spacing = 12, MinWidth = 440 };
                if (environments.Length == 0) panel.Children.Add(Ui.Text(L10n.Text("请先添加可执行命令的运行环境。")));
                else
                {
                    panel.Children.Add(choice);
                    panel.Children.Add(hint);
                }
                var dialog = ImportDialog(L10n.Text("选择运行环境"), panel);
                void UpdateActions()
                {
                    if (choice.SelectedIndex < 0) return;
                    var environment = environments[choice.SelectedIndex];
                    var supportsImport = ImportsAgents(environment);
                    var cohub = environment.Kind == RuntimeEnvironmentKind.CohubRuntime;
                    dialog.PrimaryButtonText = supportsImport ? L10n.Text("查找代理") : L10n.Text("查看已安装");
                    dialog.SecondaryButtonText = supportsImport && !cohub ? L10n.Text("手动配置…") : "";
                    hint.Text = cohub ? L10n.Text("此运行时上的 Harness 由 Cohub 运行。导入后即可在输入区选用。")
                        : !supportsImport ? L10n.Text("此环境暂时无法启动代理会话。可以查看安装，或选择其他环境导入。")
                        : environment.BuiltIn && !device.IsLocal ? L10n.Text("本机指当前所选执行设备。") : "";
                    hint.Visibility = hint.Text.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
                }
                choice.SelectionChanged += (_, _) => UpdateActions();
                UpdateActions();
                var result = await window.ShowDialog(dialog);
                if (result == ContentDialogResult.None || window.IsClosed || device != window.ConfigurationDevice || choice.SelectedIndex < 0) return;
                var selected = environments[choice.SelectedIndex];
                previousEnvironment = selected.Id;
                if (result == ContentDialogResult.Secondary)
                {
                    if (await ConfigureImport(selected.Id) is { } saved)
                        await ShowImportSetup(device, selected.DisplayName(), [saved]);
                    return;
                }
                if (!await ReviewImport(device, selected)) return;
            } while (!window.IsClosed && device == window.ConfigurationDevice);
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("代理导入向导"), problem, device);
            if (!window.IsClosed && device == window.ConfigurationDevice) Ui.Show(failure, Core.Describe(problem));
        }
    }

    static bool ImportsAgents(AgentRuntimeSummary environment) =>
        environment.Capabilities.InteractiveStdio || environment.Kind == RuntimeEnvironmentKind.CohubRuntime;

    async Task<bool> ReviewImport(Device device, AgentRuntimeSummary environment)
    {
        var canImport = ImportsAgents(environment);
        var cohub = environment.Kind == RuntimeEnvironmentKind.CohubRuntime;
        var panel = new StackPanel { Spacing = 10, MinWidth = 480 };
        var body = new StackPanel { Spacing = 8 };
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        var diagnostic = Ui.Error();
        diagnostic.IsTextSelectionEnabled = true;
        var saveDetails = ImportDetails(L10n.Text("保存失败 · 查看详情"), diagnostic);
        saveDetails.Visibility = Visibility.Collapsed;
        var back = new Button { Content = L10n.Text("换环境") };
        var manual = new Button { Content = L10n.Text("手动配置…") };
        var onward = new Button { Content = L10n.Text("继续设置") };
        actions.Children.Add(back);
        actions.Children.Add(manual);
        actions.Children.Add(onward);
        panel.Children.Add(Ui.Muted(environment.DisplayName()));
        panel.Children.Add(body);
        panel.Children.Add(saveDetails);
        panel.Children.Add(actions);

        var dialog = ImportDialog(L10n.Text("正在查找代理"), panel);
        dialog.Resources["ContentDialogMaxWidth"] = 640.0;
        var options = new List<(CheckBox Choice, AgentHarnessInput Harness)>();
        var saved = new List<(string Id, string Name, RuntimeKind Type, bool Enabled)>();
        var phase = ImportScan.Scanning;
        int found = 0;
        bool active = true, saving = false, configure = false, showSetup = false, changeEnvironment = false;

        void UpdateSubmit()
        {
            var count = options.Count(item => item.Choice.IsChecked == true);
            dialog.Title = phase switch
            {
                ImportScan.Scanning => L10n.Text("正在查找代理"),
                ImportScan.Failed => L10n.Text("无法扫描运行环境"),
                _ when found == 0 => L10n.Text("未找到代理"),
                _ => canImport ? L10n.Text("选择要导入的代理") : L10n.Text("已安装的代理"),
            };
            dialog.PrimaryButtonText = phase switch
            {
                ImportScan.Scanning => "",
                ImportScan.Failed => L10n.Text("重试扫描"),
                _ when !canImport => L10n.Text("完成"),
                _ when found == 0 => cohub ? L10n.Text("完成") : L10n.Text("手动配置…"),
                _ => count == 0 ? L10n.Text("导入所选") : L10n.Text("导入 {value} 项", count),
            };
            dialog.SecondaryButtonText = phase == ImportScan.Ready && canImport ? L10n.Text("重新扫描") : "";
            dialog.CloseButtonText = !canImport && phase == ImportScan.Ready ? "" : saved.Count > 0 ? L10n.Text("关闭") : L10n.Text("取消");
            dialog.IsPrimaryButtonEnabled = !saving && phase != ImportScan.Scanning && (phase == ImportScan.Failed || !canImport || found == 0 || count > 0);
            dialog.IsSecondaryButtonEnabled = !saving && phase == ImportScan.Ready;
            back.Visibility = !saving && phase != ImportScan.Scanning && saved.Count == 0 ? Visibility.Visible : Visibility.Collapsed;
            manual.Visibility = !saving && canImport && !cohub && phase == ImportScan.Ready && found > 0 ? Visibility.Visible : Visibility.Collapsed;
            onward.Visibility = !saving && saved.Count > 0 ? Visibility.Visible : Visibility.Collapsed;
            actions.Visibility = actions.Children.OfType<FrameworkElement>().Any(item => item.Visibility == Visibility.Visible)
                ? Visibility.Visible : Visibility.Collapsed;
        }

        async Task Discover()
        {
            phase = ImportScan.Scanning;
            options.Clear();
            body.Children.Clear();
            saveDetails.Visibility = Visibility.Collapsed;
            body.Children.Add(new ProgressRing { IsActive = true, Width = 24, Height = 24 });
            UpdateSubmit();
            try
            {
                var candidates = await core.Call(device, NativeOperation.ConfigurationRead, app => app.DiscoverAgentHarnesses(environment.Id));
                if (!active || window.IsClosed) return;
                phase = ImportScan.Ready;
                found = candidates.Length;
                body.Children.Clear();
                if (candidates.Length == 0)
                {
                    body.Children.Add(Ui.Text(cohub ? L10n.Text("此运行时没有报告可用的 Harness。")
                        : canImport ? L10n.Text("请在此环境安装代理，或手动填写程序路径。") : L10n.Text("此环境没有发现可查看的安装。")));
                    return;
                }
                if (!canImport)
                {
                    body.Children.Add(Ui.Muted(L10n.Text("此连接暂时无法启动代理会话。换一个运行环境即可继续导入。")));
                    foreach (var candidate in candidates) body.Children.Add(ImportCandidate(candidate));
                    return;
                }
                var available = candidates.Where(item => item.Supported && !item.AlreadyConfigured).ToArray();
                if (available.Length == 0) body.Children.Add(Ui.Muted(L10n.Text("没有可导入的代理。")));
                foreach (var candidate in available)
                {
                    var title = CandidateTitle(candidate);
                    var choice = new CheckBox { Content = title };
                    var detail = available.Count(item => CandidateTitle(item) == title) > 1
                        ? candidate.Harness.Settings.GetValueOrDefault("binary", "") : null;
                    choice.Checked += (_, _) => UpdateSubmit();
                    choice.Unchecked += (_, _) => UpdateSubmit();
                    options.Add((choice, candidate.Harness));
                    body.Children.Add(ImportCandidate(candidate, choice, detail));
                }
                var others = candidates.Where(item => !item.Supported || item.AlreadyConfigured).ToArray();
                if (others.Length > 0)
                {
                    var list = new StackPanel { Spacing = 4 };
                    foreach (var item in others) list.Children.Add(ImportCandidate(item, detail: item.AlreadyConfigured ? L10n.Text("已配置") : L10n.Diagnostic(item.Detail)));
                    body.Children.Add(ImportDetails(L10n.Text("其他安装（{value}）", others.Length), list));
                }
            }
            catch (Exception problem)
            {
                if (!active || window.IsClosed) return;
                phase = ImportScan.Failed;
                body.Children.Clear();
                body.Children.Add(Ui.Text(L10n.Text("请检查连接后重试，或选择其他环境。")));
                var detail = Ui.Muted(Core.Describe(problem));
                detail.IsTextSelectionEnabled = true;
                body.Children.Add(ImportDetails(L10n.Text("诊断详情"), detail));
                Problems.Report(L10n.Text("发现代理"), problem, device);
            }
            finally
            {
                if (active && !window.IsClosed) UpdateSubmit();
            }
        }

        dialog.Opened += async (_, _) => await Discover();
        dialog.Closed += (_, _) => active = false;
        dialog.Closing += (_, e) => e.Cancel = saving;
        dialog.SecondaryButtonClick += async (_, e) =>
        {
            e.Cancel = true;
            await Discover();
        };
        back.Click += (_, _) => { changeEnvironment = true; dialog.Hide(); };
        manual.Click += (_, _) => { configure = true; dialog.Hide(); };
        onward.Click += (_, _) => { showSetup = true; dialog.Hide(); };
        dialog.PrimaryButtonClick += async (_, e) =>
        {
            if (phase == ImportScan.Failed)
            {
                e.Cancel = true;
                await Discover();
                return;
            }
            if (!canImport) return;
            if (found == 0) { configure = !cohub; return; }

            var deferral = e.GetDeferral();
            saving = true;
            body.IsHitTestVisible = false;
            saveDetails.Visibility = Visibility.Collapsed;
            UpdateSubmit();
            try
            {
                bool failed = false;
                foreach (var (choice, harness) in options.Where(item => item.Choice.IsChecked == true).ToArray())
                {
                    if (await Write(device, L10n.Text("导入代理「{value}」", harness.Name), app => app.UpsertAgentHarness(harness), diagnostic))
                    {
                        saved.Add((harness.Id, harness.Name, harness.TypeId, harness.Enabled));
                        choice.IsChecked = false;
                        choice.Content = L10n.Text("{value} · 已配置", harness.Name);
                        choice.IsEnabled = false;
                    }
                    else failed = true;
                }
                e.Cancel = failed;
                showSetup = !failed;
                if (failed) saveDetails.Visibility = Visibility.Visible;
            }
            catch (Exception problem)
            {
                e.Cancel = true;
                Ui.Show(diagnostic, Core.Describe(problem));
                saveDetails.Visibility = Visibility.Visible;
                Problems.Report(L10n.Text("导入代理"), problem, device);
            }
            finally
            {
                saving = false;
                body.IsHitTestVisible = true;
                UpdateSubmit();
                deferral.Complete();
            }
        };
        UpdateSubmit();
        await window.ShowDialog(dialog);
        if (window.IsClosed || device != window.ConfigurationDevice) return false;
        if (configure && await ConfigureImport(environment.Id) is { } configured)
        {
            saved.Add(configured);
            showSetup = true;
        }
        if (showSetup && saved.Count > 0) await ShowImportSetup(device, environment.DisplayName(), saved, accounts: !cohub);
        return changeEnvironment;
    }

    static string CandidateTitle(HarnessDiscoveryCandidate candidate) =>
        candidate.Version is { } version ? $"{candidate.Harness.Name} {version}" : candidate.Harness.Name;

    static FrameworkElement ImportCandidate(HarnessDiscoveryCandidate candidate, CheckBox? check = null, string? detail = null)
    {
        var label = new StackPanel { Spacing = 2 };
        label.Children.Add(check == null ? Ui.Text(CandidateTitle(candidate)) : check);
        if (!string.IsNullOrEmpty(detail)) label.Children.Add(Ui.Muted(detail));

        var paths = new StackPanel { Spacing = 8, MaxWidth = 380 };
        foreach (var (key, name) in new[] { ("binary", L10n.Text("程序路径")), ("agentDir", L10n.Text("配置目录")) })
        {
            if (candidate.Harness.Settings.GetValueOrDefault(key) is not { Length: > 0 } value) continue;
            var copyable = Ui.Text(value);
            copyable.IsTextSelectionEnabled = true;
            paths.Children.Add(Ui.Labeled(name, copyable));
        }
        if (!candidate.Supported && detail == null) paths.Children.Add(Ui.Muted(L10n.Diagnostic(candidate.Detail)));
        var details = new Button { Content = L10n.Text("详情"), Flyout = new Flyout { Content = paths } };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(details, L10n.Text("查看安装详情：{value}", candidate.Harness.Name));
        var row = Ui.Card(label, details);
        row.MinHeight = 40;
        row.Padding = new Thickness(12, 4, 12, 4);
        return row;
    }

    async Task<(string Id, string Name, RuntimeKind Type, bool Enabled)?> ConfigureImport(string environmentId)
    {
        RuntimeInstance? saved = null;
        await Edit(null, environmentId, runtime => saved = runtime);
        return saved == null ? null : (saved.Id, saved.Name, saved.TypeId, saved.Enabled);
    }

    async Task ShowImportSetup(Device device, string environment,
        List<(string Id, string Name, RuntimeKind Type, bool Enabled)> saved, bool existing = false, bool accounts = true)
    {
        var panel = new StackPanel { Spacing = 12, MinWidth = 440 };
        if (environment.Length > 0) panel.Children.Add(Ui.Muted(environment));
        using var lifetime = new CancellationTokenSource();
        var sections = saved.Where(item => accounts && item.Enabled && Kind(item.Type)?.RuntimeAuthentication == true)
            .Select(item => new HarnessImportAccount(core, device, item.Id, item.Name, lifetime.Token, existing)).ToArray();
        foreach (var section in sections) panel.Children.Add(section.Element);

        if (!existing)
        {
            var names = new StackPanel { Spacing = 6 };
            foreach (var item in saved) names.Children.Add(Ui.Text(item.Name));
            panel.Children.Add(sections.Length == 0 ? names : ImportDetails(L10n.Text("已保存的代理（{value}）", saved.Count), names));
        }
        var dialog = ImportDialog(sections.Length == 0 ? L10n.Text("已导入代理") : L10n.Text("设置账号"), panel, L10n.Text("完成"), "");
        void UpdateCompletion() => dialog.PrimaryButtonText = existing || sections.All(section => section.Authenticated) ? L10n.Text("完成") : L10n.Text("稍后设置");
        foreach (var section in sections) section.Changed += UpdateCompletion;
        UpdateCompletion();
        dialog.Opened += (_, _) =>
        {
            foreach (var section in sections) section.Load();
        };
        dialog.Closed += (_, _) => lifetime.Cancel();
        await window.ShowDialog(dialog);
    }
}
