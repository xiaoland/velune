using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Velopack;

namespace Velune;

static class Program
{
    [STAThread]
    static void Main(string[] args)
    {
#if DEBUG
        if (args is ["--check-mark-read-evidence"])
        {
            ConversationRead.Check();
            return;
        }
#endif
        VelopackApp.Build().SetAutoApplyOnStartup(false).Run();
        WinRT.ComWrappersSupport.InitializeComWrappers();
        Application.Start(_ =>
        {
            var dispatcher = DispatcherQueue.GetForCurrentThread();
            System.Threading.SynchronizationContext.SetSynchronizationContext(
                new DispatcherQueueSynchronizationContext(dispatcher));
            new App();
        });
    }
}
