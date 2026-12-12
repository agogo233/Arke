using System;
using System.Threading.Tasks;
using Listary.FileAppPlugin;

namespace Listary.FileAppPlugin.Arke
{
    public class ArkeTab : IFileTab, IGetFolder, IOpenFolder, IOpenFolderAndSelectFile
    {
        private IntPtr _handle;

        public ArkeTab(IntPtr handle)
        {
            _handle = handle;
        }

        public Task<string> GetCurrentFolder() => Task.Run(() => ArkeClient.GetCurrentFolder(_handle));

        public Task<bool> OpenFolder(string path) => Task.Run(() => ArkeClient.Open(_handle, path, newTab: false));

        public Task<bool> OpenFolderAndSelectFile(string path) => Task.Run(() => ArkeClient.Open(_handle, path, newTab: false));
    }
}
