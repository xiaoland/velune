using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;
using Windows.UI.Core;

namespace Velune;

public sealed partial class ConversationView : UserControl
{
    internal Conversation Model { get; }
    WorkspaceWindow window;
    (string Id, bool Busy)? shownInteraction;
    readonly Dictionary<string, string> answers = [];
    readonly Dictionary<string, string> chosen = [];

    internal ConversationView(Conversation model, WorkspaceWindow window)
    {
        InitializeComponent();
        Model = model;
        this.window = window;
        AttachTranscript();
        AttachComposer();
        AttachKeyboard();
        ParentButton.Click += (_, _) =>
        {
            if (Model.ParentID is { } parent)
            {
                window.OpenLinked(parent);
            }
        };
        Input.PreviewKeyDown += InputKeyDown;
        SendButton.Click += (_, _) => Submit();
        RuntimeButton.Click += (_, _) => window.OpenSettings(SettingsPage.Runtimes);
        StopButton.Click += (_, _) => Model.Stop();
        AgentMenu.Opening += (_, _) =>
        {
            if (!window.IsClosed) FillAgentMenu();
        };
        ProjectButton.Click += (_, _) => ShowProjectPicker();
        Model.Changed += Render;
        Loaded += (_, _) => { Model.SetVisible(true); Input.Focus(FocusState.Programmatic); };
        Unloaded += (_, _) => Model.SetVisible(false);
        Render();
    }

    internal void ComposerInPane(bool inPane)
    {
        if (ComposerArea.Parent is Border host)
        {
            host.Child = null;
        }
        if (inPane && !Body.Children.Contains(ComposerArea))
        {
            Body.Children.Add(ComposerArea);
        }
        else if (!inPane)
        {
            Body.Children.Remove(ComposerArea);
        }
    }

    internal void MoveTo(WorkspaceWindow next) => window = next;

    internal void FocusInput() => Input.Focus(FocusState.Programmatic);

    public void Close()
    {
        FlushDraft();
        window.Shell.Commands.Changed -= RenderComposer;
        Model.Close();
    }

    async void Submit()
    {
        if (Model.Submission.CanResume)
        {
            ScrollToEnd();
            await Model.Continue();
        }
        else Send();
    }

    bool submittingDraft;

    async void Send()
    {
        var text = Input.Text;
        if (submittingDraft || (string.IsNullOrWhiteSpace(text) && Model.Attached.Count == 0) || Model.Busy || Model.Uploading > 0)
        {
            return;
        }
        submittingDraft = true;
        try
        {
            if (!Model.Submission.CanSubmitDraft || Model.Next.Length == 0) return;
            if (outlineFolded)
            {
                SetOutlineFolded(false, null);
            }
            ScrollToEnd();
            if (await Model.Send(text) && Input.Text == text) SetInput("");
        }
        finally
        {
            submittingDraft = false;
        }
    }

    void Render()
    {
        if (outlineFolded && Model.Configuration.Outline != OutlinePresentation.InPlace)
        {
            outlineFolded = false;
        }
        var subAgent = Model.ParentID != null;
        SubAgentBar.Visibility = Visible(subAgent);
        ComposerPanel.Visibility = Visible(!subAgent);
        Spinner.IsActive = Model.Loading;
        var noRuntime = Model.Target.Unsent && window.Listing.Loaded && Model.Configuration.Runtimes.Count == 0;
        Empty.Text = noRuntime ? L10n.Text("这台设备还没有可用的代理。")
            : Model.Loading || Model.Messages.Count > 0 || Model.HasOlderHistory ? ""
            : Model.Snapshot != null ? L10n.Text("还没有消息。")
            : Model.Target.Unsent ? L10n.Text("输入第一条消息开始会话。") : L10n.Text("无法读取这个会话，详见“问题”。");
        RuntimeButton.Visibility = Visible(noRuntime);
        RenderTranscript();
        RenderInteraction();

        AgentButton.Visibility = Visible(Model.Target.Unsent || Model.Next.Length > 0);
        AgentButton.IsEnabled = !Model.Target.Unsent || !Model.Busy;
        var nextTurn = Model.NextTurn;
        var effort = nextTurn.EffectiveEffort;
        var modelName = nextTurn.ModelName;
        if (modelName != null && effort != null) modelName = L10n.Text("{0}（{1}）", modelName, effort);
        var summary = Model.ProjectIssue == null ? modelName ?? Model.Configuration.Runtime(Model.Next)?.Name : null;
        AgentButtonSummary.Text = summary ?? L10n.Text("执行设置");
        ProjectButton.Visibility = Visible(Model.Target.Unsent);
        ProjectButton.IsEnabled = !Model.Busy;
        ProjectButton.Content = Model.Target.Project is { } project ? ProjectName(project) : L10n.Text("无项目");
        RenderComposer();
    }

    static Visibility Visible(bool visible) => visible ? Visibility.Visible : Visibility.Collapsed;

    void RenderInteraction()
    {
        var interaction = Model.Interaction;
        if (interaction == null)
        {
            shownInteraction = null;
            firstAnswer = null;
            InteractionCard.Visibility = Visibility.Collapsed;
            InteractionCard.Child = null;
            return;
        }
        if (shownInteraction is { } shown && shown.Id == interaction.Id && shown.Busy == Model.Busy)
        {
            return;
        }
        if (shownInteraction?.Id != interaction.Id)
        {
            answers.Clear();
            chosen.Clear();
        }
        shownInteraction = (interaction.Id, Model.Busy);
        firstAnswer = null;
        InteractionCard.Child = interaction.Kind switch
        {
            InteractionKind.Approval approval => Approval(interaction.Id, approval, interaction.Source),
            InteractionKind.UserInput input => Questions(interaction.Id, input.Questions, interaction.Source),
            _ => null,
        };
        InteractionCard.Visibility = Visibility.Visible;
        TakeInteractionFocusRequest();
    }

    // Only translate built-in choices. The agent owns any custom labels.
    static string OptionLabel(InteractionOption option) => (option.Id, option.Label) switch
    {
        ("yes" or "value:true", "是") or ("no" or "value:false", "否")
            or ("accept", "允许") or ("accept" or "allow", "允许这一次") or ("decline" or "deny", "拒绝")
            or ("cancel", "取消") => L10n.Text(option.Label),
        (_, "不填写（可选）") when option.Id.StartsWith("velune:elicitation:omit:", StringComparison.Ordinal) => L10n.Text(option.Label),
        (_, "权限选项") when option.ApprovalKind != null => L10n.Text(option.Label),
        _ => option.Label,
    };

    UIElement Approval(string interactionID, InteractionKind.Approval approval, InteractionSource? source)
    {
        var panel = new StackPanel { Spacing = 12 };
        panel.Children.Add(new TextBlock { Text = L10n.Diagnostic(approval.Title), Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"], TextWrapping = TextWrapping.Wrap });
        if (source is { SubAgent: true })
            panel.Children.Add(new TextBlock { Text = source.ConversationId, TextWrapping = TextWrapping.Wrap });
        if (approval.Detail.Trim().Length > 0)
        {
            var detail = approval.Detail is "请决定是否允许工具操作" or "请决定是否允许此工具操作" or "此请求需要在 Claude Code 中处理，你可以在这里取消。" ? L10n.Text(approval.Detail) : approval.Detail;
            panel.Children.Add(new ScrollViewer { MaxHeight = 180, Content = Markdown.Code(detail, 12) });
        }
        var options = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        foreach (var (option, index) in approval.Options.Select((option, index) => (option, index)))
        {
            var label = OptionLabel(option);
            var button = new Button { Content = approval.Mode == ApprovalMode.Standard && index < 9 ? $"{index + 1}  {label}" : label, IsEnabled = !Model.Busy };
            Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(button, label);
            button.Click += (_, _) => Answer(interactionID, new RuntimeInteractionReply.Decision(option.Id));
            options.Children.Add(button);
            if (approval.Mode == ApprovalMode.Standard || option.ApprovalKind == ApprovalOptionKind.RejectOnce)
                firstAnswer ??= button;
        }
        var cancel = new Button { Content = L10n.Text("取消请求"), IsEnabled = !Model.Busy };
        ToolTipService.SetToolTip(cancel, "Ctrl+Backspace");
        cancel.Click += (_, _) => Answer(interactionID, new RuntimeInteractionReply.Cancel());
        firstAnswer ??= cancel;
        options.Children.Add(cancel);
        panel.Children.Add(options);
        return panel;
    }

    UIElement Questions(string interactionID, InteractionQuestion[] questions, InteractionSource? source)
    {
        var panel = new StackPanel { Spacing = 12 };
        if (source is { SubAgent: true })
        {
            panel.Children.Add(new TextBlock { Text = source.ConversationId, TextWrapping = TextWrapping.Wrap });
        }
        var submit = new Button { Content = L10n.Text("提交"), Style = (Style)Application.Current.Resources["AccentButtonStyle"] };
        ToolTipService.SetToolTip(submit, L10n.Text("回答完毕后按 Enter"));
        void Check() => submit.IsEnabled = !Model.Busy && questions.All(question =>
            question.Options.Length == 0 ? answers.GetValueOrDefault(question.Id, "").Trim().Length > 0 : chosen.ContainsKey(question.Id));
        void Submit() => Answer(interactionID, new RuntimeInteractionReply.Answers(
            [.. questions.Select(question => new InteractionAnswer(question.Id,
                [chosen.TryGetValue(question.Id, out var value) ? value : answers.GetValueOrDefault(question.Id, "")]))]));
        void Entered(KeyRoutedEventArgs e)
        {
            if (e.Key != VirtualKey.Enter)
            {
                return;
            }
            e.Handled = true;
            if (submit.IsEnabled)
            {
                Submit();
            }
            else
            {
                MoveFocusOn();
            }
        }
        foreach (var question in questions)
        {
            var prompt = question.Id == interactionID && (question.Text == "Pi 请求输入" || question.Text.StartsWith("Pi 请求输入\n", StringComparison.Ordinal))
                ? L10n.Diagnostic(question.Text) : question.Text;
            panel.Children.Add(new TextBlock { Text = prompt, Style = (Style)Application.Current.Resources["BodyStrongTextBlockStyle"], TextWrapping = TextWrapping.Wrap });
            if (question.Options.Length == 0)
            {
                if (question.Secret)
                {
                    var secret = new PasswordBox { Password = answers.GetValueOrDefault(question.Id, "") };
                    secret.PasswordChanged += (_, _) => { answers[question.Id] = secret.Password; Check(); };
                    secret.KeyDown += (_, e) => Entered(e);
                    panel.Children.Add(secret);
                    firstAnswer ??= secret;
                }
                else
                {
                    var answer = new TextBox { Text = answers.GetValueOrDefault(question.Id, ""), TextWrapping = TextWrapping.Wrap };
                    answer.TextChanged += (_, _) => { answers[question.Id] = answer.Text; Check(); };
                    answer.KeyDown += (_, e) => Entered(e);
                    panel.Children.Add(answer);
                    firstAnswer ??= answer;
                }
                continue;
            }
            var options = new RadioButtons { MaxColumns = 4 };
            foreach (var option in question.Options)
            {
                options.Items.Add(OptionLabel(option));
            }
            if (chosen.TryGetValue(question.Id, out var selected))
            {
                options.SelectedIndex = Array.FindIndex(question.Options, option => option.Id == selected);
            }
            options.SelectionChanged += (_, _) =>
            {
                if (options.SelectedIndex is var index and >= 0)
                {
                    chosen[question.Id] = question.Options[index].Id;
                }
                Check();
            };
            options.KeyDown += (_, e) =>
            {
                if (Plain && Digit(e.Key) is { } digit && digit <= Math.Min(question.Options.Length, 9))
                {
                    e.Handled = true;
                    options.SelectedIndex = digit - 1;
                    MoveFocusOn();
                }
            };
            ToolTipService.SetToolTip(options, L10n.Text("按 1–{value} 选择", Math.Min(question.Options.Length, 9)));
            panel.Children.Add(options);
            firstAnswer ??= options;
        }
        submit.Click += (_, _) => Submit();
        var cancel = new Button { Content = L10n.Text("取消"), IsEnabled = !Model.Busy };
        ToolTipService.SetToolTip(cancel, "Ctrl+Backspace");
        cancel.Click += (_, _) => Answer(interactionID, new RuntimeInteractionReply.Cancel());
        panel.Children.Add(new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8, Children = { submit, cancel } });
        Check();
        return panel;
    }

    static MenuFlyoutItem Item(string text, Action chosen, bool enabled = true)
    {
        var item = new MenuFlyoutItem { Text = text, IsEnabled = enabled };
        item.Click += (_, _) => chosen();
        return item;
    }

    static RadioMenuFlyoutItem Choice(string group, string text, bool isChecked, Action chosen)
    {
        var item = new RadioMenuFlyoutItem { Text = text, GroupName = group, IsChecked = isChecked };
        item.Click += (_, _) => chosen();
        return item;
    }

    static MenuFlyoutItem Heading(string text) => new() { Text = text, IsEnabled = false };

    void FillAgentMenu()
    {
        AgentMenu.Items.Clear();
        var runtimeName = Model.ProjectIssue != null ? L10n.Text("选择代理") : Model.Configuration.Runtime(Model.Next)?.Name ?? L10n.Text("选择代理");

        FillExecutionDevice();
        if (Model.ProjectIssue == null && Model.Configuration.Catalog.Environment(Model.Next) is { } environment)
            AgentMenu.Items.Add(Heading(L10n.Text("运行环境：") + environment.DisplayName()));

        var runtimes = new MenuFlyoutSubItem { Text = L10n.Text("代理：") + runtimeName };
        Ui.AddAgentChoices(runtimes.Items, Model.Configuration, Model.ExecutionAgents, runtime =>
            Choice("runtime", runtime.Name, runtime.Id == Model.Next, () => Model.ChooseRuntime(runtime.Id)));
        if (runtimes.Items.Count > 0) runtimes.Items.Add(new MenuFlyoutSeparator());
        if (Model.Device.IsLocal)
            runtimes.Items.Add(Item(L10n.Text("资源库…"), window.Shell.OpenLibrary));
        runtimes.Items.Add(Item(L10n.Text("代理设置…"), () => window.OpenSettings(SettingsPage.Runtimes)));
        AgentMenu.Items.Add(runtimes);
        if (Model.ProjectIssue != null) return;

        var modelName = Model.ModelName();
        var models = new MenuFlyoutSubItem { Text = L10n.Text("模型：") + modelName };
        FillModels(models.Items);
        AgentMenu.Items.Add(models);

        var levels = Model.NextTurn.Efforts;
        if (levels.Length > 0)
        {
            var effort = Model.NextTurn.EffectiveEffort;
            var efforts = new MenuFlyoutSubItem { Text = effort is { } selected ? L10n.Text("推理强度：") + selected : L10n.Text("推理强度") };
            foreach (var level in levels)
            {
                efforts.Items.Add(Choice("effort", level, effort == level, () => Model.Choose(new TurnChoiceChange.Effort(level))));
            }
            AgentMenu.Items.Add(efforts);
        }

        if (Model.NextTurn.PermissionModes.Length > 0)
        {
            var permission = new MenuFlyoutSubItem { Text = L10n.Text("权限：") + (Model.NextTurn.PermissionMode is { } mode ? L10n.Text(mode.Label) : L10n.Text("代理默认")) };
            FillPermissionModes(permission.Items);
            AgentMenu.Items.Add(permission);
        }
        if (Model.SessionOptions.Length > 0)
        {
            var session = new MenuFlyoutSubItem { Text = L10n.Text("会话选项") };
            FillSessionOptions(session.Items);
            AgentMenu.Items.Add(session);
        }
    }

    void FillExecutionDevice()
    {
        var label = L10n.Text("执行设备：") + window.Hub.DeviceName(Model.Device);
        var devices = Model.Target.Unsent
            ? window.Hub.Devices().Select(contact => (Name: contact.Name, Device: new Device(contact.PeerId)))
                .Prepend((Name: window.Hub.DeviceName(Device.Local), Device: Device.Local))
                .Where(entry => entry.Device != Model.Device).ToArray()
            : Array.Empty<(string Name, Device Device)>();
        if (devices.Length == 0)
        {
            AgentMenu.Items.Add(Heading(label));
            return;
        }

        var menu = new MenuFlyoutSubItem { Text = label };
        menu.Items.Add(Heading(L10n.Text("在其他设备打开新窗口")));
        foreach (var (name, device) in devices)
            menu.Items.Add(Item(name, () => OpenDraftOnDevice(device)));
        AgentMenu.Items.Add(menu);
    }

    async void OpenDraftOnDevice(Device device)
    {
        var origin = window;
        var dialog = new ContentDialog
        {
            Title = L10n.Text("在其他设备打开新窗口"),
            Content = Ui.TwoLines(L10n.Text("执行设备：") + origin.Hub.DeviceName(device),
                L10n.Text("正文将复制到新窗口，新草稿从「无项目」开始。原窗口保留草稿、项目和附件。"), wrap: true),
            PrimaryButtonText = L10n.Text("打开新窗口"),
            CloseButtonText = L10n.Text("取消"),
        };
        try
        {
            if (await origin.ShowDialog(dialog) != ContentDialogResult.Primary ||
                window != origin || !Model.Target.Unsent || Model.Busy)
                return;
            if (!device.IsLocal && !origin.Hub.Devices().Any(contact => contact.PeerId == device.PeerId))
            {
                Problems.Report(L10n.Text("打开新窗口"), L10n.Text("目标设备当前不可用。"), device);
                return;
            }
            if (FlushDraft()) origin.OpenDraftOnDevice(device, Input.Text);
        }
        catch (Exception failure)
        {
            Problems.Report(L10n.Text("打开新窗口"), failure, device);
        }
    }

    void FillModels(IList<MenuFlyoutItemBase> items)
    {
        switch (Model.NextCatalog)
        {
            case { Loading: true }:
                items.Add(Heading(L10n.Text("正在读取代理的模型…")));
                break;
            case { Failure.Length: > 0 } failed:
                items.Add(Heading(L10n.Text("无法读取代理的模型：{value}", failed.Failure)));
                break;
        }
        var shownModel = Model.NextTurn.Model;
        if (shownModel == null)
            items.Add(Choice("model", L10n.Text("代理默认"), true, () => { }));
        var choices = Model.NextTurn.Models;
        void Pick(RuntimeModel model) =>
            items.Add(Choice("model", model.Name, Equals(model.Selection, shownModel), () => Model.Choose(new TurnChoiceChange.Model(model.Selection))));
        foreach (var model in choices.Where(model => model.Selection is not ModelSelection.Managed))
        {
            Pick(model);
        }
        if (choices.Any(model => model.Selection is ModelSelection.Managed))
        {
            items.Add(new MenuFlyoutSeparator());
            items.Add(Heading(L10n.Text("Velune 提供商")));
            foreach (var model in choices.Where(model => model.Selection is ModelSelection.Managed))
            {
                Pick(model);
            }
        }
        items.Add(new MenuFlyoutSeparator());
        FillModelAutoCompaction(items);
        items.Add(Item(L10n.Text("重新读取模型"), () => Model.LoadCatalog(Model.Next, true), Model.NextCatalog is not { Loading: true }));
        items.Add(Item(L10n.Text("AI 提供商设置…"), () => window.OpenSettings(SettingsPage.Providers)));
    }

    void FillPermissionModes(IList<MenuFlyoutItemBase> items)
    {
        var mode = Model.NextTurn.PermissionMode;
        if (mode == null)
            items.Add(Choice("permission", L10n.Text("代理默认"), true, () => { }));
        foreach (var option in Model.NextTurn.PermissionModes)
        {
            var item = Choice("permission", L10n.Text(option.Label), mode?.Id == option.Id, () => Model.Choose(new TurnChoiceChange.PermissionMode(option.Id)));
            ToolTipService.SetToolTip(item, L10n.Text(option.Detail));
            items.Add(item);
        }
    }

    string ProjectName(string id) => window.Listing.Projects.FirstOrDefault(project => project.Path == id)?.Name
        ?? Model.Configuration.DirectoryProjects.Values.SelectMany(projects => projects)
            .FirstOrDefault(project => project.Project == id)?.Name
        ?? Listing.LastPart(id);

    async void ShowProjectPicker()
    {
        var projects = window.Listing.Projects.Select(project => project.Path)
            .Concat(Model.Configuration.DirectoryProjects.Values.SelectMany(known => known).Select(project => project.Project))
            .Distinct(StringComparer.Ordinal)
            .Select(id => (Id: id, Name: ProjectName(id)))
            .OrderBy(project => project.Name, StringComparer.CurrentCultureIgnoreCase).ToArray();
        var search = new TextBox { PlaceholderText = L10n.Text("搜索项目名") };
        var list = new ListView { SelectionMode = ListViewSelectionMode.Single, MinHeight = 120, MaxHeight = 340 };
        var panel = new StackPanel { Spacing = 8, Children = { search, list } };
        var dialog = new ContentDialog
        {
            Title = L10n.Text("选择项目"), Content = panel,
            PrimaryButtonText = L10n.Text("选择"), SecondaryButtonText = L10n.Text("管理项目"), CloseButtonText = L10n.Text("取消"),
        };
        void Filter()
        {
            list.Items.Clear();
            var query = search.Text.Trim();
            if (L10n.Text("无项目").Contains(query, StringComparison.CurrentCultureIgnoreCase))
                list.Items.Add(new ListViewItem { Content = L10n.Text("无项目") });
            foreach (var project in projects.Where(project => project.Name.Contains(query, StringComparison.CurrentCultureIgnoreCase)))
                list.Items.Add(new ListViewItem { Content = project.Name, Tag = project.Id });
            list.SelectedItem = list.Items.OfType<ListViewItem>().FirstOrDefault(item => (string?)item.Tag == Model.Target.Project);
        }
        list.SelectionChanged += (_, _) => dialog.IsPrimaryButtonEnabled = list.SelectedItem != null;
        search.TextChanged += (_, _) => Filter();
        dialog.IsPrimaryButtonEnabled = false;
        Filter();

        var result = await window.ShowDialog(dialog);
        if (!Model.Target.Unsent) return;
        if (result == ContentDialogResult.Primary && list.SelectedItem is ListViewItem picked)
        {
            var project = (string?)picked.Tag;
            if (Model.Target.Project == project) return;
            Model.SelectProject(project);
            window.Shell.Changed();
        }
        else if (result == ContentDialogResult.Secondary)
        {
            ManageProject();
        }
    }

    async void ManageProject()
    {
        var project = Model.Target.Project;
        var owner = Model.DirectoryOwner;
        var local = Model.Configuration.Catalog.UsesLocalPaths(Model.Device, Model.Next);
        var exact = new TextBox { Header = L10n.Text("仅本次使用的目录"), Text = Model.Target.DraftDirectory ?? "", PlaceholderText = L10n.Text("留空使用项目目录或代理默认目录") };
        var panel = new StackPanel { Spacing = 8, Children = { exact } };
        var error = Ui.Error();
        var dialog = new ContentDialog
        {
            Title = project != null ? L10n.Text("管理项目 · {value}", ProjectName(project)) : L10n.Text("管理项目"),
            Content = panel, PrimaryButtonText = L10n.Text("使用目录"), CloseButtonText = L10n.Text("取消"),
            SecondaryButtonText = project != null && window.Listing.Projects.Any(known => known.Path == project) ? L10n.Text("编辑项目") : "",
        };
        if (local)
        {
            var browse = new Button { Content = L10n.Text("浏览…") };
            browse.Click += async (_, _) =>
            {
                try
                {
                    if (await window.PickFolder() is { } picked) exact.Text = picked;
                }
                catch (Exception failure) { Ui.Show(error, Core.Describe(failure)); }
            };
            panel.Children.Add(browse);
        }
        panel.Children.Add(error);
        dialog.PrimaryButtonClick += (_, args) =>
        {
            var candidate = exact.Text.Trim();
            if (candidate.Length == 0 || Path.IsPathFullyQualified(candidate) || (!local && candidate.StartsWith('/'))) return;
            args.Cancel = true;
            Ui.Show(error, L10n.Text("请填写绝对路径。"));
        };
        var result = await window.ShowDialog(dialog);
        if (result == ContentDialogResult.Secondary && project != null)
            window.EditProject(project);
        if (result != ContentDialogResult.Primary || !Model.Target.Unsent || Model.DirectoryOwner != owner) return;
        var path = exact.Text.Trim();
        Model.SelectProject(Model.Target.Project, path.Length > 0 ? path : null);
        window.Shell.Changed();
    }
}
