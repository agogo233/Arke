using System;
using System.Threading.Tasks;
using Listary.FileAppPlugin;

namespace Listary.FileAppPlugin.Arke
{
    public class ArkePlugin : IFileAppPlugin, IDisposable
    {
        public bool IsOpenedFolderProvider => true;
        public bool IsQuickSwitchTarget => false;
        public bool IsSharedAcrossApplications => false;
        public SearchBarType SearchBarType => SearchBarType.Floating;

        public Task<bool> Initialize(IFileAppPluginHost host)
        {
            return Task.FromResult(ArkeClient.Init(host));
        }

        public IFileWindow BindFileWindow(IntPtr hWnd)
        {
            if (Win32Utils.GetClassName(hWnd) == "ArkeWindow"
                && Win32Utils.GetProcessPathFromHwnd(hWnd).EndsWith("\\arke.exe", StringComparison.OrdinalIgnoreCase))
            {
                return new ArkeWindow(hWnd);
            }
            return null;
        }

        public void Dispose() => ArkeClient.Shutdown();
    }
}
