using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Velune;

sealed partial class ProviderEditor
{
    readonly PasswordBox key = new() { MinWidth = 280 };
    readonly Button reveal = new() { Content = L10n.Text("显示") };
    readonly TextBlock keyError = Ui.Error();
    readonly TextBlock signedIn = Ui.Muted("");
    readonly StackPanel signInActions = new() { Orientation = Orientation.Horizontal, Spacing = 8 };
    readonly ComboBox accountSource = new() { MinWidth = 280 };
    readonly List<LinkedClaudeLogin> logins = [];
    readonly StackPanel quotaAuthentication = new() { Spacing = 4 };
    readonly TextBox quotaID = new() { MinWidth = 280 };
    readonly PasswordBox quotaSecret = new() { MinWidth = 280 };
    readonly CheckBox quotaConfirmed = new() { Content = L10n.Text("此次保存时确认此来源对应当前模型 Key 的个人 Coding Plan") };
    readonly TextBlock quotaStatus = Ui.Muted(""), quotaError = Ui.Error();
    readonly Button clearQuota = new() { Content = L10n.Text("清除额度查询认证") };
    bool clearingQuota;

    void BuildAuthentication()
    {
        switch (authenticationSource)
        {
            case ProviderAuthenticationSource.ApiKey:
                Section(L10n.Text("认证"));
                var keyRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
                keyRow.Children.Add(key);
                keyRow.Children.Add(reveal);
                key.PasswordChanged += (_, _) => Changed();
                reveal.Click += (_, _) => RevealKey();
                body.Children.Add(Ui.Card(Ui.Field(Ui.TwoLines("API key", L10n.Text("保存在这台电脑的应用私有配置中。"), true), "", keyError), keyRow));
                break;
            case ProviderAuthenticationSource.CodexOAuth:
            case ProviderAuthenticationSource.ClaudeCli:
            case ProviderAuthenticationSource.RuntimeProvider:
                Section(L10n.Text("认证"));
                if (authenticationSource == ProviderAuthenticationSource.ClaudeCli)
                {
                    BuildAccountSource();
                }
                var status = new StackPanel { Spacing = 2 };
                status.Children.Add(Ui.Text(authenticationSource switch
                {
                    ProviderAuthenticationSource.CodexOAuth => L10n.Text("ChatGPT 账户"),
                    ProviderAuthenticationSource.ClaudeCli => L10n.Text("Claude 账户"),
                    _ => L10n.Text("认证来源"),
                }));
                status.Children.Add(signedIn);
                body.Children.Add(Ui.Card(status, signInActions));
                break;
            case ProviderAuthenticationSource.AntigravityCli:
                Section(L10n.Text("认证"));
                body.Children.Add(Ui.Card(Ui.TwoLines("Antigravity CLI", L10n.Text("使用本机已有的 agy 登录。请先在 agy 中登录。"), true)));
                break;
        }
        if (quotaSource == ProviderQuotaSource.ArkCodingUsage)
        {
            BuildQuotaAuthentication();
        }
        ShowAuthentication();
    }

    void BuildAccountSource()
    {
        accountSource.Items.Add(L10n.Text("在 Velune 中登录新账户"));
        accountSource.Items.Add(L10n.Text("本机 Claude Code 登录"));
        logins.Add(new LinkedClaudeLogin.UserDefault());
        foreach (var runtime in page.Runtimes)
        {
            if (page.RuntimeTypes.FirstOrDefault(type => type.Id == runtime.TypeId)?.FamilyId == "claude-code")
            {
                accountSource.Items.Add(new ComboBoxItem { Content = Ui.TwoLines(runtime.Name, L10n.Text("Claude Code 代理登录")) });
                logins.Add(new LinkedClaudeLogin.Runtime(runtime.Id));
            }
        }
        accountSource.SelectedIndex = SavedSource();
        accountSource.SelectionChanged += (_, _) =>
        {
            Changed();
            ShowAuthentication();
        };
        body.Children.Add(Ui.Card(Ui.TwoLines(L10n.Text("账户来源"), L10n.Text("沿用的登录由 Claude Code 保存与续期；Velune 不复制凭据，也不退出它。"), true), accountSource));
    }

    int SavedSource() => existing?.Authentication.LinkedLogin is { } linked && logins.IndexOf(linked) is var index and >= 0 ? index + 1 : 0;

    bool SourceChanged => authenticationSource == ProviderAuthenticationSource.ClaudeCli && accountSource.SelectedIndex != SavedSource();

    bool Linked => authenticationSource == ProviderAuthenticationSource.ClaudeCli && accountSource.SelectedIndex > 0;

    bool NeedsLogin => authenticationSource == ProviderAuthenticationSource.CodexOAuth
        || (authenticationSource == ProviderAuthenticationSource.ClaudeCli && !Linked);

    void ShowAuthentication()
    {
        if (authenticationSource == ProviderAuthenticationSource.AntigravityCli)
        {
            return;
        }
        var authentication = existing?.Authentication;
        if (authenticationSource == ProviderAuthenticationSource.ApiKey)
        {
            var saved = authentication?.Configured ?? false;
            key.PlaceholderText = saved ? L10n.Text("已保存；留空保持不变") : "";
            reveal.Visibility = saved && key.PasswordRevealMode != PasswordRevealMode.Visible ? Visibility.Visible : Visibility.Collapsed;
            return;
        }
        signInActions.Children.Clear();
        if (existing == null || SourceChanged)
        {
            signedIn.Text = Linked ? L10n.Text("保存后沿用此登录。") : existing == null ? L10n.Text("保存后登录。") : L10n.Text("保存后需在 Velune 中重新登录。");
            if (NeedsLogin)
            {
                signInActions.Children.Add(Action(L10n.Text("保存并登录…"), Login));
            }
            return;
        }
        var label = authentication!.AccountLabel is { Length: > 0 } account ? L10n.Text("：{value}", account) : "";
        var from = authentication.Provenance?.DisplayName is { Length: > 0 } provenance ? L10n.Diagnostic(provenance) + " · " : "";
        signedIn.Text = from + (authentication.Configured
            ? (authentication.Method == AuthenticationMethod.OAuth ? L10n.Text("已登录") : L10n.Text("已配置")) + label
            : authentication.Method == AuthenticationMethod.OAuth ? L10n.Text("未登录") : L10n.Text("未配置"));
        foreach (var action in authentication.Actions)
        {
            if (action.Id == "logout" && !authentication.Configured)
            {
                continue;
            }
            Action? chosen = action.Id switch
            {
                "login" => Login,
                "logout" => Logout,
                "inspect" => Inspect,
                _ => null,
            };
            if (chosen != null)
            {
                signInActions.Children.Add(Action(action.Id == "logout" ? L10n.Text("退出登录…") : L10n.Text(action.Label), chosen));
            }
        }
    }

    static Button Action(string label, Action chosen)
    {
        var button = new Button { Content = label };
        button.Click += (_, _) => chosen();
        return button;
    }

    AuthenticationEdit AuthenticationEdit()
    {
        if (authenticationSource == ProviderAuthenticationSource.ApiKey && key.Password.Trim() is { Length: > 0 } value)
        {
            return new AuthenticationEdit.SetApiKey(value);
        }
        if (SourceChanged)
        {
            return accountSource.SelectedIndex > 0
                ? new AuthenticationEdit.UseClaudeCodeLogin(logins[accountSource.SelectedIndex - 1])
                : new AuthenticationEdit.Clear();
        }
        return new AuthenticationEdit.Keep();
    }

    async void RevealKey()
    {
        if (existing is not { } provider)
        {
            return;
        }
        try
        {
            var saved = await Task.Run(() => page.Core.Local.ReadProviderApiKey(ProvidersPage.DefaultGateway, provider.Id));
            building = true;
            key.Password = saved;
            building = false;
            key.PasswordRevealMode = PasswordRevealMode.Visible;
            reveal.Visibility = Visibility.Collapsed;
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("读取提供商的 API key"), problem);
        }
    }

    async void Login()
    {
        if ((existing == null || dirty) && !await Save())
        {
            return;
        }
        if (existing is not { } provider)
        {
            return;
        }
        try
        {
            Saved(await ProviderFlows.Login(page.Core, page.Window, provider.Id, provider.Name));
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("登录提供商"), problem);
        }
    }

    async void Logout()
    {
        if (existing is not { } provider
            || !await Ui.Confirm(page.Window, L10n.Text("退出登录？"), L10n.Text("「{value}」需要重新登录后才能使用。", provider.Name), L10n.Text("退出登录")))
        {
            return;
        }
        try
        {
            Saved((await Task.Run(() => page.Core.Local.AuthenticationLogout(ProvidersPage.DefaultGateway, provider.Id))).Gateways);
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("退出提供商的登录"), problem);
        }
    }

    async void Inspect()
    {
        if (existing is not { } provider)
        {
            return;
        }
        try
        {
            var gateways = await Task.Run(() =>
            {
                page.Core.Local.AuthenticationInspect(ProvidersPage.DefaultGateway, provider.Id);
                return page.Core.Local.List().Gateways;
            });
            Saved(gateways);
        }
        catch (Exception problem)
        {
            Problems.Report(L10n.Text("检查提供商的认证"), problem);
        }
    }

    void BuildQuotaAuthentication()
    {
        Section(L10n.Text("额度查询认证"));
        body.Children.Add(Ui.Card(Ui.TwoLines(L10n.Text("状态"), L10n.Text("模型 API key 与此处 AK/SK 分别用于模型和额度查询。账户归属未自动核验。"), true), quotaStatus));
        body.Children.Add(Ui.Card(Ui.Text("AccessKey ID"), quotaID));
        body.Children.Add(Ui.Card(Ui.Field(Ui.TwoLines("SecretAccessKey", L10n.Text("输入完整 AK/SK 替换；留空保留。改模型 Key 后需再次确认，有上限且未确认时暂停派发。上限按此来源观测执行，不是计费硬预算。"), true), "", quotaError), quotaSecret));
        var confirm = new StackPanel { Spacing = 8 };
        confirm.Children.Add(quotaConfirmed);
        confirm.Children.Add(clearQuota);
        body.Children.Add(Ui.Card(confirm));
        quotaID.TextChanged += (_, _) => Changed();
        quotaSecret.PasswordChanged += (_, _) => Changed();
        quotaConfirmed.Click += (_, _) => Changed();
        clearQuota.Click += (_, _) =>
        {
            quotaID.Text = "";
            quotaSecret.Password = "";
            quotaConfirmed.IsChecked = false;
            clearingQuota = true;
            Changed();
            ShowQuotaAuthentication();
        };
        ShowQuotaAuthentication();
    }

    void ShowQuotaAuthentication()
    {
        if (quotaSource != ProviderQuotaSource.ArkCodingUsage)
        {
            return;
        }
        var described = existing?.QuotaAuthentication ?? new QuotaAuthenticationDescription(false, false);
        quotaStatus.Text = clearingQuota ? L10n.Text("保存后清除")
            : described is { Configured: true, BindingConfirmed: true } ? L10n.Text("已由用户确认关联")
            : described.Configured ? L10n.Text("需要重新确认关联")
            : L10n.Text("尚未配置");
        clearQuota.Visibility = described.Configured && !clearingQuota ? Visibility.Visible : Visibility.Collapsed;
    }

    bool QuotaIncomplete()
    {
        var incomplete = quotaSource == ProviderQuotaSource.ArkCodingUsage
            && (quotaID.Text.Trim().Length == 0) != (quotaSecret.Password.Trim().Length == 0);
        Ui.Show(quotaError, incomplete ? L10n.Text("额度查询需要完整 AK/SK") : "");
        return incomplete;
    }

    QuotaAuthenticationEdit? QuotaEdit()
    {
        var (id, secret) = (quotaID.Text.Trim(), quotaSecret.Password.Trim());
        var confirmed = quotaConfirmed.IsChecked == true;
        if (clearingQuota)
        {
            clearingQuota = false;
            return new QuotaAuthenticationEdit.Clear();
        }
        if (id.Length > 0 && secret.Length > 0)
        {
            return new QuotaAuthenticationEdit.SetAccessKey(id, secret, confirmed);
        }
        return confirmed ? new QuotaAuthenticationEdit.ConfirmBinding() : null;
    }
}
