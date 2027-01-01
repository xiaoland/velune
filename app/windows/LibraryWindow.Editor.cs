using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Velune;

sealed partial class LibraryWindow
{
    FrameworkElement Editor(Draft draft, Action touched, bool readOnly)
    {
        var panel = new StackPanel { Spacing = 12 };
        TextBox Text(string header, string value, Action<string> set, bool lines = false, string placeholder = "")
        {
            var box = new TextBox
            {
                Header = header,
                Text = value,
                IsReadOnly = readOnly,
                PlaceholderText = placeholder,
                AcceptsReturn = lines,
                TextWrapping = lines ? TextWrapping.Wrap : TextWrapping.NoWrap,
                MinHeight = lines ? 120 : 0,
                MaxHeight = lines ? 480 : double.PositiveInfinity,
            };
            ScrollViewer.SetVerticalScrollBarVisibility(box, ScrollBarVisibility.Auto);
            box.TextChanged += (_, _) =>
            {
                if (!readOnly)
                {
                    set(box.Text);
                    touched();
                }
            };
            return box;
        }
        switch (draft.Kind)
        {
            case RuntimeResourceKind.UserInstructions:
                var body = Text(L10n.Text("内容"), draft.Body, value => draft.Body = value, lines: true);
                body.MinHeight = 280;
                panel.Children.Add(Ui.Field(body, L10n.Text("启用后整体写入代理的用户指令文件；每个代理只能启用一份指令。")));
                break;
            case RuntimeResourceKind.Skills:
                var entry = Text("SKILL.md", draft.Body, value => draft.Body = value, lines: true);
                entry.FontFamily = new FontFamily("Cascadia Mono, Consolas");
                entry.MinHeight = 280;
                panel.Children.Add(Ui.Field(entry, L10n.Text("技能的入口，以 YAML frontmatter（name、description）开头。")));
                if (draft.Files.Length > 0)
                {
                    panel.Children.Add(Ui.Muted(L10n.Text("其他文件随资源保留，在此不编辑：{value}", string.Join(L10n.Text("、"), draft.Files.Select(file => file.Path)))));
                }
                break;
            case RuntimeResourceKind.PathRules:
            case RuntimeResourceKind.OutputStyles:
            case RuntimeResourceKind.CommandPolicies:
            case RuntimeResourceKind.Commands:
                if (draft.Kind == RuntimeResourceKind.PathRules)
                    panel.Children.Add(Text(L10n.Text("文件匹配模式"), draft.Pattern, value => draft.Pattern = value));
                if (draft.Kind == RuntimeResourceKind.Commands)
                {
                    panel.Children.Add(Text(L10n.Text("描述"), draft.Description, value => draft.Description = value));
                    panel.Children.Add(Text(L10n.Text("参数提示"), draft.ArgumentHint, value => draft.ArgumentHint = value));
                }
                var approval = draft.Kind == RuntimeResourceKind.CommandPolicies;
                var content = Text(approval ? "Codex .rules" : L10n.Text("内容"), draft.Body, value => draft.Body = value, lines: true);
                content.MinHeight = 280;
                panel.Children.Add(approval ? Ui.Field(content, L10n.Text("规则可以允许命令免审批执行，请先审阅。")) : content);
                break;
            case RuntimeResourceKind.Hooks:
                var trigger = new ComboBox { Header = L10n.Text("触发事件"), MinWidth = 200, IsEnabled = !readOnly };
                foreach (var name in VeluneBindingsMethods.ResourceHookEvents()) trigger.Items.Add(name);
                trigger.SelectedItem = draft.HookEvent;
                var matcher = Text(L10n.Text("匹配工具名"), draft.HookMatcher, value => draft.HookMatcher = value,
                    placeholder: L10n.Text("可选，正则表达式"));
                matcher.IsEnabled = VeluneBindingsMethods.ResourceHookUsesMatcher(draft.HookEvent);
                trigger.SelectionChanged += (_, _) =>
                {
                    if (trigger.SelectedItem is not string selected) return;
                    draft.HookEvent = selected;
                    matcher.IsEnabled = VeluneBindingsMethods.ResourceHookUsesMatcher(selected);
                    touched();
                };
                panel.Children.Add(trigger);
                panel.Children.Add(matcher);
                panel.Children.Add(Text(L10n.Text("超时（秒）"), draft.Timeout, value => draft.Timeout = value, placeholder: L10n.Text("可选")));
                panel.Children.Add(Ui.Field(Text(L10n.Text("自动执行的命令"), draft.Body, value => draft.Body = value, lines: true),
                    L10n.Text("启用后，代理可自动执行命令。Codex 需要先在 /hooks 中确认信任。")));
                break;
            case RuntimeResourceKind.McpServers:
                panel.Children.Add(McpEditor(draft, touched, readOnly));
                break;
            default:
                panel.Children.Add(Text(L10n.Text("描述"), draft.Description, value => draft.Description = value, lines: true));
                var instructions = Text(L10n.Text("指令"), draft.Instructions, value => draft.Instructions = value, lines: true);
                instructions.MinHeight = 200;
                panel.Children.Add(instructions);
                panel.Children.Add(SubagentModelField(draft, touched, readOnly));
                var effort = new ComboBox { Header = L10n.Text("推理强度"), MinWidth = 200, IsEnabled = !readOnly };
                effort.Items.Add(new ComboBoxItem { Content = L10n.Text("不指定"), Tag = "" });
                foreach (var level in Efforts.Union(draft.Effort.Length > 0 ? new[] { draft.Effort } : Array.Empty<string>()))
                {
                    effort.Items.Add(new ComboBoxItem { Content = level, Tag = level });
                }
                effort.SelectedItem = effort.Items.OfType<ComboBoxItem>().First(item => (string)item.Tag == draft.Effort);
                effort.SelectionChanged += (_, _) =>
                {
                    draft.Effort = (string)((ComboBoxItem)effort.SelectedItem).Tag;
                    touched();
                };
                panel.Children.Add(Ui.Field(effort, L10n.Text("各代理只写入它接受的级别，其余在写入报告中说明。")));
                panel.Children.Add(Ui.Field(Text(L10n.Text("工具"), draft.Tools, value => draft.Tools = value, placeholder: L10n.Text("例如 Read, Grep")), L10n.Text("以逗号分隔；留空沿用代理的默认。")));
                panel.Children.Add(SkillChoices(draft, touched, readOnly));
                break;
        }
        return panel;
    }

    FrameworkElement SubagentModelField(Draft draft, Action touched, bool readOnly)
    {
        var field = new StackPanel { Spacing = 8 };
        var choice = new RadioButtons { Header = L10n.Text("模型"), IsEnabled = !readOnly };
        foreach (var name in new[] { L10n.Text("沿用父会话"), L10n.Text("原生模型 ID"), L10n.Text("Velune 模型") })
        {
            choice.Items.Add(name);
        }
        choice.SelectedIndex = (int)draft.Model;
        var native = new TextBox { Text = draft.NativeModel, PlaceholderText = L10n.Text("代理提供商的 model ID"), IsReadOnly = readOnly };
        native.TextChanged += (_, _) =>
        {
            if (!readOnly)
            {
                draft.NativeModel = native.Text;
                touched();
            }
        };
        var velune = new ComboBox { MinWidth = 320, PlaceholderText = L10n.Text("选择 Velune 模型"), IsEnabled = !readOnly };
        foreach (var provider in gateways.SelectMany(gateway => gateway.Providers))
        {
            foreach (var model in provider.Models)
            {
                velune.Items.Add(new ComboBoxItem { Content = $"{provider.Name} · {(model.Nickname.Length > 0 ? model.Nickname : model.ProviderModelId)}", Tag = model.RecordKey });
            }
        }
        if (draft.VeluneModel.Length > 0 && !velune.Items.OfType<ComboBoxItem>().Any(item => (string)item.Tag == draft.VeluneModel))
        {
            velune.Items.Add(new ComboBoxItem { Content = L10n.Text("已移除的模型"), Tag = draft.VeluneModel });
        }
        velune.SelectedItem = velune.Items.OfType<ComboBoxItem>().FirstOrDefault(item => (string)item.Tag == draft.VeluneModel);
        velune.SelectionChanged += (_, _) =>
        {
            if (velune.SelectedItem is ComboBoxItem { Tag: string key })
            {
                draft.VeluneModel = key;
                touched();
            }
        };
        var help = Ui.Muted("");
        void Show()
        {
            native.Visibility = draft.Model == SubagentModel.Native ? Visibility.Visible : Visibility.Collapsed;
            velune.Visibility = draft.Model == SubagentModel.Velune ? Visibility.Visible : Visibility.Collapsed;
            help.Text = draft.Model switch
            {
                SubagentModel.Native => L10n.Text("写入原生定义；经 Velune 网关的轮次中，由 Velune 中唯一具有此 model ID 的模型提供。"),
                SubagentModel.Velune => L10n.Text("不写入原生定义，只提供给经 Velune 网关的轮次；代理用自己的提供商时看不到它。"),
                _ => L10n.Text("子代理使用父会话的模型。"),
            };
        }
        choice.SelectionChanged += (_, _) =>
        {
            if (choice.SelectedIndex >= 0 && (SubagentModel)choice.SelectedIndex != draft.Model)
            {
                draft.Model = (SubagentModel)choice.SelectedIndex;
                touched();
                Show();
            }
        };
        Show();
        field.Children.Add(choice);
        field.Children.Add(native);
        field.Children.Add(velune);
        field.Children.Add(help);
        return field;
    }

    FrameworkElement SkillChoices(Draft draft, Action touched, bool readOnly)
    {
        var field = new StackPanel { Spacing = 4 };
        field.Children.Add(new TextBlock { Text = L10n.Text("技能") });
        var names = templates.Where(template => template.Kind == RuntimeResourceKind.Skills).Select(template => template.Name)
            .Union(draft.Skills).OrderBy(name => name, StringComparer.CurrentCulture).ToList();
        if (names.Count == 0)
        {
            field.Children.Add(Ui.Muted(L10n.Text("资源库中还没有技能。")));
        }
        foreach (var name in names)
        {
            var check = new CheckBox { Content = name, IsChecked = draft.Skills.Contains(name), IsEnabled = !readOnly };
            check.Click += (_, _) =>
            {
                draft.Skills.Remove(name);
                if (check.IsChecked == true)
                {
                    draft.Skills.Add(name);
                }
                touched();
            };
            field.Children.Add(check);
        }
        field.Children.Add(Ui.Muted(L10n.Text("子代理启动时载入所选技能；目前只有 Claude Code 支持，技能也需启用于同一代理。")));
        return field;
    }

    FrameworkElement McpEditor(Draft draft, Action touched, bool readOnly)
    {
        var panel = new StackPanel { Spacing = 12 };
        var fields = new StackPanel { Spacing = 12 };
        var json = new TextBox
        {
            Header = "JSON",
            AcceptsReturn = true,
            IsReadOnly = readOnly,
            FontFamily = new FontFamily("Cascadia Mono, Consolas"),
            MinHeight = 240,
            Visibility = Visibility.Collapsed,
        };
        var jsonNote = Ui.Muted("");
        var asJson = new ToggleSwitch { Header = L10n.Text("以 JSON 编辑"), OnContent = "JSON", OffContent = L10n.Text("字段") };
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(asJson, L10n.Text("以 JSON 编辑"));
        void ShowFields()
        {
            fields.Children.Clear();
            var transport = new RadioButtons { Header = L10n.Text("连接方式"), MaxColumns = 2, IsEnabled = !readOnly };
            transport.Items.Add(L10n.Text("本地命令"));
            transport.Items.Add("HTTP");
            transport.SelectedIndex = draft.Http ? 1 : 0;
            transport.SelectionChanged += (_, _) =>
            {
                if (transport.SelectedIndex >= 0 && (transport.SelectedIndex == 1) != draft.Http)
                {
                    draft.Http = transport.SelectedIndex == 1;
                    touched();
                    ShowFields();
                }
            };
            fields.Children.Add(transport);
            TextBox Line(string header, string value, Action<string> set, bool lines = false)
            {
                var box = new TextBox { Header = header, Text = value, IsReadOnly = readOnly, AcceptsReturn = lines, MinHeight = lines ? 80 : 0 };
                box.TextChanged += (_, _) =>
                {
                    if (!readOnly)
                    {
                        set(box.Text);
                        touched();
                    }
                };
                return box;
            }
            if (draft.Http)
            {
                fields.Children.Add(Line("URL", draft.Url, value => draft.Url = value));
                fields.Children.Add(Pairs(L10n.Text("请求头"), draft.Headers, touched, readOnly));
            }
            else
            {
                fields.Children.Add(Line(L10n.Text("命令"), draft.Command, value => draft.Command = value));
                fields.Children.Add(Ui.Field(Line(L10n.Text("参数"), draft.Args, value => draft.Args = value, lines: true), L10n.Text("每行一个，不经 shell。")));
                fields.Children.Add(Ui.Field(Line(L10n.Text("工作目录"), draft.Cwd, value => draft.Cwd = value), L10n.Text("可选；不支持的代理在写入报告中说明。")));
                fields.Children.Add(Pairs(L10n.Text("环境变量"), draft.Env, touched, readOnly));
            }
            fields.Children.Add(Ui.Field(Line(L10n.Text("超时（秒）"), draft.Timeout, value => draft.Timeout = value), L10n.Text("一次工具调用最长的时间；可选。")));
        }
        asJson.Toggled += (_, _) =>
        {
            if (asJson.IsOn)
            {
                json.Text = draft.McpJson();
                jsonNote.Text = L10n.Text("可粘贴文档中的声明：单个服务器的对象，或含一个服务器的 mcpServers。超时在字段中设定。");
                json.Visibility = Visibility.Visible;
                fields.Visibility = Visibility.Collapsed;
                return;
            }
            if (!readOnly)
            {
                var (error, ignored) = draft.ReadMcpJson(json.Text);
                if (error != null)
                {
                    jsonNote.Text = error;
                    asJson.IsOn = true;
                    return;
                }
                jsonNote.Text = ignored.Length > 0 ? L10n.Text("未带入的字段：{value}", string.Join(L10n.Text("、"), ignored)) : "";
                touched();
                ShowList();
            }
            json.Visibility = Visibility.Collapsed;
            fields.Visibility = Visibility.Visible;
            ShowFields();
        };
        ShowFields();
        panel.Children.Add(asJson);
        panel.Children.Add(fields);
        panel.Children.Add(json);
        panel.Children.Add(jsonNote);
        return panel;
    }

    static FrameworkElement Pairs(string header, List<Pair> pairs, Action touched, bool readOnly)
    {
        var panel = new StackPanel { Spacing = 6 };
        panel.Children.Add(new TextBlock { Text = header });
        var rows = new StackPanel { Spacing = 6 };
        panel.Children.Add(rows);
        void ShowRows()
        {
            rows.Children.Clear();
            foreach (var pair in pairs)
            {
                var row = new Grid { ColumnSpacing = 8 };
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1.4, GridUnitType.Star) });
                row.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                var key = new TextBox { Text = pair.Key, PlaceholderText = L10n.Text("名称"), IsReadOnly = readOnly };
                key.TextChanged += (_, _) =>
                {
                    pair.Key = key.Text;
                    touched();
                };
                var value = new PasswordBox { Password = pair.Value, PlaceholderText = L10n.Text("值"), PasswordRevealMode = PasswordRevealMode.Peek, IsEnabled = !readOnly };
                Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(value, L10n.Text("{value} 的值", (pair.Key.Length > 0 ? pair.Key : header)));
                value.PasswordChanged += (_, _) =>
                {
                    pair.Value = value.Password;
                    touched();
                };
                Grid.SetColumn(value, 1);
                var remove = Ui.IconButton("\uE711", L10n.Text("移除"));
                remove.IsEnabled = !readOnly;
                remove.Click += (_, _) =>
                {
                    pairs.Remove(pair);
                    touched();
                    ShowRows();
                };
                Grid.SetColumn(remove, 2);
                row.Children.Add(key);
                row.Children.Add(value);
                row.Children.Add(remove);
                rows.Children.Add(row);
            }
        }
        ShowRows();
        if (!readOnly)
        {
            var add = new HyperlinkButton { Content = L10n.Text("添加") };
            add.Click += (_, _) =>
            {
                pairs.Add(new Pair());
                ShowRows();
            };
            panel.Children.Add(add);
        }
        return panel;
    }
}
