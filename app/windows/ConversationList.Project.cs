using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed partial class ConversationList
{
    internal async void EditProject(string path)
    {
        var target = Device;
        if (Listing.Projects.FirstOrDefault(item => item.Path == path) is not { } listed) return;
        ProjectLibrary library;
        try
        {
            var result = await window.Shell.Core.Call(target, NativeOperation.ConfigurationRead,
                app => app.ManageProjectLibrary(new ProjectLibraryOperation.Read()));
            if (target != Device || result is not ProjectLibraryResult.Library(var snapshot, _)) return;
            library = snapshot;
        }
        catch (Exception failure)
        {
            Problems.Report(L10n.Text("编辑项目"), failure, target);
            return;
        }
        if (library.Projects.FirstOrDefault(item => item.Id == path) is not { } project) return;

        // The sidebar only projects paths. Keep the original sites, spaces and matching clues.
        var locations = project.Locations.Select(location => new ConfirmedProjectLocation(location,
            [.. project.Clues.Where(clue => clue.Site == null || location is ProjectLocation.Directory dir && dir.Site == clue.Site)])).ToList();
        var name = new TextBox { Header = L10n.Text("名称"), Text = project.Name };
        var folderList = new ListView { SelectionMode = ListViewSelectionMode.Single, MaxHeight = 200 };
        var catalog = Listing.Configuration.Catalog;
        var environments = catalog.Environments.Where(env => env.Kind != RuntimeEnvironmentKind.CohubRuntime).ToArray();
        var preferred = Listing.Configuration.DirectoryProjects
            .Where(pair => pair.Value.Any(item => item.Project == path))
            .Select(pair => catalog.Environment(pair.Key)).FirstOrDefault(env => env != null);
        var environment = new ComboBox { Header = L10n.Text("运行环境"), HorizontalAlignment = HorizontalAlignment.Stretch };
        foreach (var env in environments)
            environment.Items.Add(new ComboBoxItem { Content = env.DisplayName(), Tag = env });
        var preferredIndex = Array.FindIndex(environments, env => env.Id == preferred?.Id);
        environment.SelectedIndex = preferredIndex >= 0 ? preferredIndex : Array.FindIndex(environments, env => env.BuiltIn);
        if (environments.Length == 1) environment.SelectedIndex = 0;
        AgentRuntimeSummary? Selected() => (environment.SelectedItem as ComboBoxItem)?.Tag as AgentRuntimeSummary;
        bool Local() => target.IsLocal && Selected() is { BuiltIn: true, Kind: RuntimeEnvironmentKind.Local };
        var add = new TextBox();
        var addButton = new Button { Content = L10n.Text("添加") };
        var browse = new Button { Content = L10n.Text("浏览…") };
        var remove = new Button { Content = L10n.Text("移除") };
        var makePrimary = new Button { Content = L10n.Text("移到首位") };
        var error = Ui.Error();
        var dialog = new ContentDialog
        {
            Title = L10n.Text("编辑项目"),
            PrimaryButtonText = L10n.Text("保存"),
            CloseButtonText = L10n.Text("取消"),
            DefaultButton = ContentDialogButton.Primary,
        };
        var busy = false;
        void UpdateControls()
        {
            dialog.IsPrimaryButtonEnabled = !busy && !string.IsNullOrWhiteSpace(name.Text);
            environment.IsEnabled = !busy;
            add.IsEnabled = addButton.IsEnabled = !busy && Selected() != null;
            add.PlaceholderText = Local() ? L10n.Text("文件夹的绝对路径") : L10n.Text("运行环境中的绝对路径");
            browse.Visibility = Local() ? Visibility.Visible : Visibility.Collapsed;
            browse.IsEnabled = !busy;
            remove.IsEnabled = !busy && folderList.SelectedIndex >= 0;
            makePrimary.IsEnabled = !busy && folderList.SelectedIndex > 0;
        }
        void Show(int selected)
        {
            folderList.Items.Clear();
            foreach (var entry in locations)
            {
                var (title, host, context) = entry.Location switch
                {
                    ProjectLocation.Directory dir => (dir.Path, dir.Site.HostId, dir.Site.Filesystem),
                    ProjectLocation.Native space => (space.Space.SpaceId, space.Space.HostId, space.Space.RuntimeId),
                    _ => throw new InvalidOperationException(),
                };
                var hub = window.Shell.Hub;
                var member = hub.State?.Members.FirstOrDefault(item => item.PeerId == host);
                var device = member == null ? host : hub.TrustedName(member);
                folderList.Items.Add(new ListViewItem { Content = Ui.TwoLines(title, $"{device} · {context}") });
            }
            folderList.SelectedIndex = Math.Min(selected, locations.Count - 1);
            UpdateControls();
        }
        async Task Add(bool pick)
        {
            if (busy || Selected() is not { } env) return;
            busy = true;
            UpdateControls();
            Ui.Show(error, "");
            try
            {
                var folder = pick ? await window.PickFolder() : add.Text.Trim();
                if (string.IsNullOrWhiteSpace(folder)) return;
                if ((Local() || !folder.StartsWith('/')) && !Path.IsPathFullyQualified(folder))
                {
                    Ui.Show(error, L10n.Text("请填写绝对路径"));
                    return;
                }
                var input = new ProjectLocationInput.EnvironmentDirectory(env.Id, folder);
                var result = await window.Shell.Core.Call(target, NativeOperation.ConfigurationRead,
                    app => app.ManageProjectLibrary(new ProjectLibraryOperation.ConfirmLocation(input)));
                if (result is not ProjectLibraryResult.ConfirmedLocation(var confirmed)) return;
                var index = locations.FindIndex(item => item.Location == confirmed.Location);
                if (index < 0) locations.Add(confirmed);
                add.Text = "";
                Show(index < 0 ? locations.Count - 1 : index);
            }
            catch (Exception failure)
            {
                Ui.Show(error, Core.Describe(failure));
            }
            finally
            {
                busy = false;
                UpdateControls();
            }
        }
        name.TextChanged += (_, _) => UpdateControls();
        folderList.SelectionChanged += (_, _) => UpdateControls();
        environment.SelectionChanged += (_, _) => UpdateControls();
        addButton.Click += async (_, _) => await Add(false);
        browse.Click += async (_, _) => await Add(true);
        remove.Click += (_, _) =>
        {
            var index = folderList.SelectedIndex;
            if (index < 0) return;
            locations.RemoveAt(index);
            Show(index);
        };
        makePrimary.Click += (_, _) =>
        {
            var index = folderList.SelectedIndex;
            if (index <= 0) return;
            var entry = locations[index];
            locations.RemoveAt(index);
            locations.Insert(0, entry);
            Show(0);
        };
        Show(-1);
        var addRow = new Grid { ColumnSpacing = 8 };
        addRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        addRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        addRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        addRow.Children.Add(add);
        Grid.SetColumn(addButton, 1);
        addRow.Children.Add(addButton);
        Grid.SetColumn(browse, 2);
        addRow.Children.Add(browse);
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        actions.Children.Add(makePrimary);
        actions.Children.Add(remove);
        var panel = new StackPanel { Spacing = 12, MinWidth = 440 };
        panel.Children.Add(name);
        panel.Children.Add(Ui.Labeled(L10n.Text("位置"), new Border { Style = Ui.Style("CardStyle"), CornerRadius = new CornerRadius(4), Child = folderList }));
        panel.Children.Add(actions);
        if (environments.Length > 0)
        {
            panel.Children.Add(environment);
            panel.Children.Add(Ui.Field(addRow, L10n.Text("工作目录在任一文件夹中的会话都归入此项目。"), error));
        }
        if (listed.Worktrees.Length > 0)
        {
            var worktrees = new StackPanel { Spacing = 2 };
            foreach (var worktree in listed.Worktrees)
            {
                worktrees.Children.Add(Ui.Muted(worktree));
            }
            panel.Children.Add(Ui.Labeled(L10n.Text("按所属仓库归入的 Git worktree"), worktrees));
        }
        panel.Children.Add(Ui.Muted(L10n.Text("项目的名称与文件夹只是 Velune 的列表记录，不改变会话的工作目录或执行位置。")));
        dialog.Content = new ScrollViewer { Content = panel, Padding = new Thickness(0, 0, 16, 0), MaxHeight = 520 };
        dialog.Resources["ContentDialogMaxWidth"] = 600.0;
        if (await window.ShowDialog(dialog) != ContentDialogResult.Primary) return;

        var edit = new ProjectLibraryEdit.Edit(project.Id, name.Text.Trim(), [.. locations], project.MatchClues);
        Listings.Change(target, L10n.Text("保存项目"), NativeOperation.ConfigurationWrite, app =>
        {
            app.ManageProjectLibrary(new ProjectLibraryOperation.Edit(library.Revision, edit));
            return app.List();
        });
    }
}
