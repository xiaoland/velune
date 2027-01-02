using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed partial class RuntimesPage
{
    const string RuntimeDirectoryKey = "agentDir";

    sealed record Extras(AgentHarnessBindingSummary.Bound? Binding,
        AcpLaunch? Launch, NewConversationChoice Start, string? ManagedHome);


    async Task<Extras?> ReadExtras(Device device, HarnessCatalog catalog, RuntimeInstance? existing, RuntimeTypeDescriptor kind)
    {
        if (existing == null)
        {
            var local = catalog.Environments.FirstOrDefault(runtime => runtime is { BuiltIn: true, Kind: RuntimeEnvironmentKind.Local });
            var defaultBinding = local == null ? null : new AgentHarnessBindingSummary.Bound(local.Id, new HarnessHomePolicy.Inherit());
            return new Extras(defaultBinding, null, new NewConversationChoice.LastChosen(), null);
        }
        try
        {
            return await core.Call(device, NativeOperation.ConfigurationRead, application =>
            {
                var binding = catalog.Binding(existing.Id);
                var launch = kind.LaunchOptions ? application.AcpLaunch(existing.Id) : null;
                var start = VeluneBindingsMethods.RuntimeNewConversationChoice(existing);
                var home = binding?.Home is HarnessHomePolicy.Managed && catalog.UsesLocalPaths(device, existing.Id)
                    ? application.RuntimeHomeDirectory(existing.Id) : null;
                return new Extras(binding, launch, start, home);
            });
        }
        catch (Exception problem)
        {
            if (!window.IsClosed && window.ConfigurationDevice == device) Ui.Show(failure, Core.Describe(problem));
            Problems.Report(L10n.Text("读取代理「{value}」的设置", existing.Name), problem, device);
            return null;
        }
    }

    static Expander Section(string title, string summary, UIElement content) => new()
    {
        Header = Ui.TwoLines(title, summary),
        Content = content,
        HorizontalAlignment = HorizontalAlignment.Stretch,
        HorizontalContentAlignment = HorizontalAlignment.Stretch,
    };

    sealed class HomeSection
    {
        static readonly string[] names = [L10n.Text("继承执行用户的 HOME"), L10n.Text("指定目录"), L10n.Text("由 Velune 管理")];
        readonly Device device;
        readonly HarnessCatalog catalog;
        readonly Extras saved;
        readonly ComboBox environment = new() { Header = L10n.Text("运行环境"), HorizontalAlignment = HorizontalAlignment.Stretch, PlaceholderText = L10n.Text("选择运行环境") };
        readonly ComboBox choice = new() { Header = "HOME", HorizontalAlignment = HorizontalAlignment.Stretch };
        readonly TextBox path = new() { Header = L10n.Text("HOME 目录"), PlaceholderText = L10n.Text("执行机器上的绝对路径") };
        readonly Grid pathRow = new() { ColumnSpacing = 8 };
        readonly Button browse = new() { Content = L10n.Text("浏览…"), VerticalAlignment = VerticalAlignment.Bottom };
        readonly StackPanel managedLocation = new() { Spacing = 4 };
        readonly TextBlock error = Ui.Error();

        public Expander Element { get; }
        public event Action? Changed;
        public bool Managed => choice.SelectedIndex == 2;
        AgentRuntimeSummary? SelectedEnvironment => environment.SelectedIndex >= 0 ? catalog.Environments[environment.SelectedIndex] : null;
        public string? RuntimeId => SelectedEnvironment?.Id;
        bool PosixPaths => SelectedEnvironment?.Capabilities.WorkspacePaths == WorkspacePaths.Posix;
        public bool UsesLocalPaths => device.IsLocal
            && SelectedEnvironment is { BuiltIn: true, Kind: RuntimeEnvironmentKind.Local };

        public HomeSection(Window window, Device device, HarnessCatalog catalog, Extras saved, string? fixedEnvironmentId)
        {
            this.device = device;
            this.catalog = catalog;
            this.saved = saved;
            foreach (var runtime in catalog.Environments) environment.Items.Add(runtime.DisplayName());
            environment.SelectedIndex = Array.FindIndex(catalog.Environments, runtime => runtime.Id == (fixedEnvironmentId ?? saved.Binding?.RuntimeId));
            environment.IsEnabled = fixedEnvironmentId == null;
            foreach (var name in names) choice.Items.Add(name);
            var home = saved.Binding?.Home ?? new HarnessHomePolicy.Inherit();
            choice.SelectedIndex = home switch
            {
                HarnessHomePolicy.Existing => 1,
                HarnessHomePolicy.Managed => 2,
                _ => 0,
            };
            path.Text = home is HarnessHomePolicy.Existing existingHome ? existingHome.Path : "";
            pathRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            pathRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            browse.Click += async (_, _) =>
            {
                try
                {
                    if (await Native.PickFolder(window) is { } picked) path.Text = picked;
                }
                catch (Exception problem)
                {
                    Ui.Show(error, Core.Describe(problem));
                }
            };
            Grid.SetColumn(browse, 1);
            pathRow.Children.Add(path);
            pathRow.Children.Add(browse);

            var panel = new StackPanel { Spacing = 8 };
            panel.Children.Add(environment);
            if (saved.Binding == null && RuntimeId == null)
            {
                panel.Children.Add(Ui.Muted(L10n.Text("选择运行环境以修复代理绑定。")));
            }
            panel.Children.Add(Ui.Muted(L10n.Text("更换运行环境后，原生会话和工作区仍保留在原环境。")));
            panel.Children.Add(Ui.Field(choice, L10n.Text("Velune 管理时为此实例单独准备 HOME，原有凭据和会话仍保存在原处。")));
            panel.Children.Add(pathRow);
            panel.Children.Add(error);
            if (saved.ManagedHome is { } managedHome)
            {
                var shown = Directory.Exists(managedHome);
                var reveal = new HyperlinkButton { Content = L10n.Text("在资源管理器中显示"), IsEnabled = shown };
                reveal.Click += (_, _) =>
                {
                    try
                    {
                        var explorer = new System.Diagnostics.ProcessStartInfo("explorer.exe");
                        explorer.ArgumentList.Add(managedHome);
                        System.Diagnostics.Process.Start(explorer);
                    }
                    catch (Exception problem)
                    {
                        Ui.Show(error, Core.Describe(problem));
                    }
                };
                managedLocation.Children.Add(Ui.Labeled(L10n.Text("位置"), new TextBlock
                {
                    Text = managedHome + (shown ? "" : L10n.Text("（首次运行时创建）")),
                    IsTextSelectionEnabled = true,
                    TextWrapping = TextWrapping.Wrap,
                }));
                managedLocation.Children.Add(reveal);
                panel.Children.Add(managedLocation);
            }
            Element = Section(L10n.Text("运行环境"), Summary, panel);
            environment.SelectionChanged += (_, _) => Update();
            choice.SelectionChanged += (_, _) => Update();
            Update();
        }

        string Summary => SelectedEnvironment?.DisplayName()
            ?? L10n.Text("请选择运行环境");

        void Update()
        {
            Element.Header = Ui.TwoLines(L10n.Text("运行环境"), Summary + " · " + names[Math.Max(choice.SelectedIndex, 0)]);
            pathRow.Visibility = choice.SelectedIndex == 1 ? Visibility.Visible : Visibility.Collapsed;
            browse.Visibility = UsesLocalPaths ? Visibility.Visible : Visibility.Collapsed;
            managedLocation.Visibility = Managed && UsesLocalPaths && RuntimeId == saved.Binding?.RuntimeId
                ? Visibility.Visible : Visibility.Collapsed;
            Ui.Show(error, "");
            Changed?.Invoke();
        }

        public bool IsValidPath(string path) => !path.Contains('\0')
            && (!UsesLocalPaths || Path.IsPathFullyQualified(path))
            && (!PosixPaths || path.StartsWith('/'));

        public HarnessHomePolicy? Read()
        {
            Ui.Show(error, "");
            var chosen = path.Text.Trim();
            var message = RuntimeId == null ? L10n.Text("请选择运行环境")
                : choice.SelectedIndex == 1 && (chosen.Length == 0 || !IsValidPath(chosen)) ? L10n.Text("请填写执行机器上 HOME 目录的绝对路径")
                : null;
            if (message != null)
            {
                Ui.Show(error, message);
                Element.IsExpanded = true;
                return null;
            }
            return choice.SelectedIndex switch
            {
                1 => new HarnessHomePolicy.Existing(chosen),
                2 => new HarnessHomePolicy.Managed(),
                _ => new HarnessHomePolicy.Inherit(),
            };
        }
    }

    sealed class LaunchSection
    {
        readonly TextBox arguments = new() { Header = L10n.Text("启动参数"), AcceptsReturn = true, TextWrapping = TextWrapping.NoWrap, MinHeight = 64, PlaceholderText = L10n.Text("每行一个参数") };
        readonly TextBox environment = new() { Header = L10n.Text("环境变量"), AcceptsReturn = true, TextWrapping = TextWrapping.NoWrap, MinHeight = 64, PlaceholderText = L10n.Text("每行一个：名称=值") };
        readonly TextBlock error = Ui.Error();

        public Expander Element { get; }

        public LaunchSection(AcpLaunch? launch)
        {
            arguments.Text = string.Join("\r", launch?.Args ?? []);
            environment.Text = string.Join("\r", (launch?.Environment ?? []).OrderBy(entry => entry.Key, StringComparer.Ordinal).Select(entry => entry.Key + "=" + entry.Value));
            var panel = new StackPanel { Spacing = 8 };
            panel.Children.Add(Ui.Field(arguments, L10n.Text("按原样传给代理程序，不经过 shell。")));
            panel.Children.Add(Ui.Field(environment, L10n.Text("只加给这个代理的进程。")));
            panel.Children.Add(error);
            Element = Section(L10n.Text("启动参数"), launch is { Args.Length: > 0 } or { Environment.Count: > 0 } ? L10n.Text("{0} 个参数，{1} 个环境变量", launch.Args.Length, launch.Environment.Count) : L10n.Text("无"), panel);
        }

        static IEnumerable<string> Lines(TextBox box) => box.Text.Split('\r', '\n').Where(line => line.Trim().Length > 0);

        public AcpLaunch? Read()
        {
            var variables = new Dictionary<string, string>();
            foreach (var line in Lines(environment))
            {
                var at = line.IndexOf('=');
                var name = at > 0 ? line[..at].Trim() : "";
                if (name.Length == 0)
                {
                    Ui.Show(error, L10n.Text("环境变量要写成“名称=值”：{value}", line.Trim()));
                    Element.IsExpanded = true;
                    return null;
                }
                variables[name] = line[(at + 1)..];
            }
            Ui.Show(error, "");
            return new AcpLaunch([.. Lines(arguments)], variables);
        }
    }

    Expander AgentInfo(Device device, RuntimeInstance runtime)
    {
        var shown = new TextBlock { TextWrapping = TextWrapping.Wrap, IsTextSelectionEnabled = true };
        var read = new Button { Content = L10n.Text("读取代理信息") };
        var panel = new StackPanel { Spacing = 8 };
        panel.Children.Add(Ui.Muted(L10n.Text("启动此代理并询问它的名称、版本、能力与登录方式。")));
        panel.Children.Add(read);
        panel.Children.Add(shown);
        read.Click += async (_, _) =>
        {
            read.IsEnabled = false;
            shown.Text = L10n.Text("正在读取…");
            try
            {
                var info = await core.Call(device, NativeOperation.ConfigurationRead, application => application.AcpRuntimeInfo(runtime.Id));
                static string Yes(bool value) => value ? L10n.Text("是") : L10n.Text("否");
                var lines = new List<string>
                {
                    info.AgentInfo is { } agent ? L10n.Text("代理：{0}（{1} {2}）", agent.Title ?? agent.Name, agent.Name, agent.Version) : L10n.Text("代理未说明自己的名称与版本。"),
                    L10n.Text("加载会话：{0}　列出会话：{1}　恢复会话：{2}", Yes(info.Capabilities.LoadSession), Yes(info.Capabilities.ListSessions), Yes(info.Capabilities.ResumeSession)),
                    L10n.Text("关闭会话：{0}　删除会话：{1}", Yes(info.Capabilities.CloseSession), Yes(info.Capabilities.DeleteSession)),
                    info.AuthMethods.Length > 0
                        ? L10n.Text("登录方式：{value}", string.Join(L10n.Text("、"), info.AuthMethods.Select(method => method.Description is { Length: > 0 } about ? L10n.Text("{0}（{1}）", method.Name, about) : method.Name)))
                        : L10n.Text("登录方式：无"),
                };
                shown.Text = string.Join("\n", lines);
            }
            catch (Exception problem)
            {
                shown.Text = Core.Describe(problem);
                Problems.Report(L10n.Text("读取代理「{value}」的信息", runtime.Name), problem, device);
            }
            read.IsEnabled = true;
        };
        return Section(L10n.Text("代理信息"), L10n.Text("名称、版本、能力与登录方式"), panel);
    }

    sealed class StartsSection
    {
        static readonly string[] names = [L10n.Text("上次的选择"), L10n.Text("代理默认"), L10n.Text("指定")];
        readonly Core core;
        readonly Device device;
        readonly RuntimeInstance? runtime;
        readonly RuntimeTypeDescriptor kind;
        readonly PermissionMode[] modes;
        readonly ComboBox choice = new() { Header = L10n.Text("新会话开始时"), HorizontalAlignment = HorizontalAlignment.Stretch };
        readonly ComboBox model = new() { Header = L10n.Text("模型"), HorizontalAlignment = HorizontalAlignment.Stretch };
        readonly DropDownButton effort = new() { HorizontalAlignment = HorizontalAlignment.Stretch };
        readonly MenuFlyout effortMenu = new();
        readonly TextBlock effortHint = Ui.Muted(L10n.Text("请选择模型以确定推理强度"));
        readonly ComboBox permission = new() { Header = L10n.Text("权限"), HorizontalAlignment = HorizontalAlignment.Stretch };
        readonly TextBlock state = new() { Style = Ui.Style("SecondaryTextStyle"), TextWrapping = TextWrapping.Wrap };
        readonly StackPanel chosenParts = new() { Spacing = 8 };
        List<(ModelSelection? Selection, string Name)> models = [(null, L10n.Text("代理默认"))];
        RuntimeModelCatalog? catalog;
        string? chosenEffort;
        bool showingModels;
        bool read;

        public Expander Element { get; }

        public StartsSection(Core core, Device device, RuntimeInstance? runtime, RuntimeTypeDescriptor kind, NewConversationChoice? start)
        {
            this.core = core;
            this.device = device;
            this.runtime = runtime;
            this.kind = kind;
            modes = kind.PermissionModes;
            foreach (var name in names)
            {
                choice.Items.Add(name);
            }
            var set = start as NewConversationChoice.Chosen;
            choice.SelectedIndex = set == null ? 0 : set.Choice is { Model: null, Effort: null, PermissionMode: null } ? 1 : 2;
            permission.Items.Add(L10n.Text("代理默认"));
            foreach (var mode in modes)
            {
                permission.Items.Add(L10n.Text(mode.Label));
            }
            permission.SelectedIndex = set?.Choice.PermissionMode is { } id ? Array.FindIndex(modes, mode => mode.Id == id) + 1 : 0;
            permission.Visibility = modes.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
            if (set?.Choice.Model is { } chosen)
            {
                models.Add((chosen, Named(chosen)));
            }
            chosenEffort = set?.Choice.Effort;
            ShowModels(set?.Choice.Model);
            model.SelectionChanged += (_, _) =>
            {
                if (showingModels) return;
                var next = Resolve();
                if (chosenEffort is { } level && (next.ChosenModelUnavailable || !next.Efforts.Contains(level)))
                {
                    chosenEffort = null;
                }
                ShowEffort(next);
            };
            effort.Flyout = effortMenu;
            effortMenu.Opening += (_, _) => FillEffortMenu();

            chosenParts.Children.Add(state);
            chosenParts.Children.Add(model);
            chosenParts.Children.Add(effort);
            chosenParts.Children.Add(effortHint);
            chosenParts.Children.Add(permission);
            var panel = new StackPanel { Spacing = 8 };
            panel.Children.Add(Ui.Field(choice, L10n.Text("会话尚未在此代理上运行且没有单独选择时，使用这里的设置。选用代理默认时，模型与权限沿用代理设置，Velune 为支持推理强度的模型选择可用的中间档位。")));
            panel.Children.Add(chosenParts);
            choice.SelectionChanged += (_, _) => Show();
            Element = Section(L10n.Text("新会话"), names[choice.SelectedIndex], panel);
            Show();
        }

        static string Named(ModelSelection selection) => selection switch
        {
            ModelSelection.Native native => native.ModelId,
            ModelSelection.Managed managed => managed.ModelRecordKey,
            _ => L10n.Text("模型"),
        };

        void Show()
        {
            var setting = choice.SelectedIndex == 2;
            chosenParts.Visibility = setting ? Visibility.Visible : Visibility.Collapsed;
            if (!setting)
            {
                return;
            }
            if (runtime == null)
            {
                state.Text = L10n.Text("保存后可以指定模型；现在只能指定权限。");
                model.IsEnabled = false;
            }
            else if (!read)
            {
                read = true;
                ReadModels(runtime.Id);
            }
        }

        async void ReadModels(string runtimeID)
        {
            state.Text = L10n.Text("正在读取代理的模型…");
            model.IsEnabled = false;
            try
            {
                var observed = await core.Call(device, NativeOperation.ConfigurationRead, application =>
                    application.RuntimeModelObservation(runtimeID, null, null, null, RuntimeModelReadMode.Automatic));
                var listed = observed.LastGood?.Models ?? [];
                var keep = Selected();
                catalog = observed;
                models = [(null, L10n.Text("代理默认")), .. listed.Select(entry => ((ModelSelection?)entry.Selection, entry.Name))];
                if (keep is { } selection && !models.Any(entry => Equals(entry.Selection, selection)))
                {
                    models.Add((selection, L10n.Text("{value}（目录中没有）", Named(selection))));
                }
                ShowModels(keep);
                state.Text = "";
            }
            catch (Exception problem)
            {
                state.Text = L10n.Text("无法读取模型：{value}", Core.Describe(problem));
            }
            model.IsEnabled = true;
        }

        ModelSelection? Selected() => model.SelectedIndex > 0 && model.SelectedIndex < models.Count
            ? models[model.SelectedIndex].Selection : null;

        NextTurn Resolve() => VeluneApplicationApiMethods.ResolveNextTurn(new NextTurnInput(
            runtime?.Id ?? "", kind, [], new NewConversationChoice.Chosen(new TurnChoice(Selected(), chosenEffort, null)),
            Catalog: catalog));

        void ShowModels(ModelSelection? selected)
        {
            showingModels = true;
            model.Items.Clear();
            foreach (var entry in models)
            {
                model.Items.Add(entry.Name);
            }
            var at = models.FindIndex(entry => Equals(entry.Selection, selected));
            model.SelectedIndex = Math.Max(at, 0);
            showingModels = false;
            ShowEffort(Resolve());
        }

        void ShowEffort(NextTurn next)
        {
            var level = next.ChosenModelUnavailable ? null : next.EffectiveEffort;
            effort.Content = level == null ? null : L10n.Text("推理强度：{value}", level);
            effort.Visibility = level == null ? Visibility.Collapsed : Visibility.Visible;
            effortHint.Visibility = catalog != null && !next.EffortReady && !next.ChosenModelUnavailable
                ? Visibility.Visible : Visibility.Collapsed;
        }

        void FillEffortMenu()
        {
            effortMenu.Items.Clear();
            var next = Resolve();
            foreach (var level in next.Efforts)
            {
                var item = new RadioMenuFlyoutItem { Text = level, GroupName = "runtime-effort", IsChecked = level == next.EffectiveEffort };
                item.Click += (_, _) =>
                {
                    chosenEffort = level;
                    ShowEffort(Resolve());
                };
                effortMenu.Items.Add(item);
            }
        }

        public NewConversationChoice Read()
        {
            NewConversationChoice chosen = choice.SelectedIndex switch
            {
                1 => new NewConversationChoice.Chosen(new TurnChoice(null, null, null)),
                2 => new NewConversationChoice.Chosen(new TurnChoice(
                    Selected(),
                    chosenEffort,
                    permission.SelectedIndex > 0 ? modes[permission.SelectedIndex - 1].Id : null)),
                _ => new NewConversationChoice.LastChosen(),
            };
            return chosen;
        }
    }
}
