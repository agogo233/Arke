using System;
using System.Threading.Tasks;
using Listary.FileAppPlugin;

namespace Listary.FileAppPlugin.Arke
{
    public class ArkeWindow : IFileWindow, IOpenFolder, IOpenFolderAndSelectFile
    {
        public IntPtr Handle { get; }

        public ArkeWindow(IntPtr hWnd)
        {
            Handle = hWnd;
        }

        public Task<IFileTab> GetCurrentTab() => Task.FromResult<IFileTab>(new ArkeTab(Handle));

        public Task<bool> OpenFolder(string path) => Task.Run(() => ArkeClient.Open(Handle, path, newTab: true));

        public Task<bool> OpenFolderAndSelectFile(string path) => Task.Run(() => ArkeClient.Open(Handle, path, newTab: true));
    }
}
