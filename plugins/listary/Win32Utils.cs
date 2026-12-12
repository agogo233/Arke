using System;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

namespace Listary.FileAppPlugin.Arke
{
    internal static class Win32Utils
    {
        private const uint WM_COPYDATA = 0x004A;
        private const uint WM_QUIT = 0x0012;
        private const int WS_POPUP = unchecked((int)0x80000000u);
        private const int ERROR_CLASS_EXISTS = 1435;

        private static readonly object ReplyGate = new object();
        private static readonly AutoResetEvent ReplyEvent = new AutoResetEvent(false);
        private static byte[] _reply;

        private static WndProc _wndProc;
        private static IntPtr _replyWindow;

        public delegate IntPtr WndProc(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

        [StructLayout(LayoutKind.Sequential)]
        public struct COPYDATASTRUCT
        {
            public IntPtr dwData;
            public uint cbData;
            public IntPtr lpData;
        }

        [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
        private struct WNDCLASSEXW
        {
            public uint cbSize;
            public uint style;
            public WndProc lpfnWndProc;
            public int cbClsExtra;
            public int cbWndExtra;
            public IntPtr hInstance;
            public IntPtr hIcon;
            public IntPtr hCursor;
            public IntPtr hbrBackground;
            [MarshalAs(UnmanagedType.LPWStr)] public string lpszMenuName;
            [MarshalAs(UnmanagedType.LPWStr)] public string lpszClassName;
            public IntPtr hIconSm;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct MSG
        {
            public IntPtr hwnd;
            public uint message;
            public IntPtr wParam;
            public IntPtr lParam;
            public uint time;
            public Point pt;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct Point
        {
            public int x;
            public int y;
        }

        private enum ProcessAccessFlags : uint
        {
            QueryLimitedInformation = 0x00001000,
        }

        [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern int GetClassNameW(IntPtr hWnd, StringBuilder lpClassName, int nMaxCount);

        [DllImport("user32.dll")]
        private static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);

        [DllImport("kernel32.dll")]
        private static extern IntPtr OpenProcess(ProcessAccessFlags dwDesiredAccess, bool bInheritHandle, int dwProcessId);

        [DllImport("kernel32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern bool QueryFullProcessImageNameW(IntPtr hProcess, int dwFlags, StringBuilder lpExeName, ref int lpdwSize);

        [DllImport("kernel32.dll", SetLastError = true)]
        [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool CloseHandle(IntPtr hObject);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
        private static extern IntPtr GetModuleHandle(string lpModuleName);

        [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern ushort RegisterClassExW(ref WNDCLASSEXW lpwcx);

        [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
        private static extern IntPtr CreateWindowExW(uint dwExStyle, string lpClassName, string lpWindowName, uint dwStyle,
            int x, int y, int nWidth, int nHeight, IntPtr hWndParent, IntPtr hMenu, IntPtr hInstance, IntPtr lpParam);

        [DllImport("user32.dll")]
        private static extern IntPtr DefWindowProcW(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam);

        [DllImport("user32.dll")]
        private static extern int GetMessageW(out MSG lpMsg, IntPtr hWnd, uint wMsgFilterMin, uint wMsgFilterMax);

        [DllImport("user32.dll")]
        private static extern bool TranslateMessage(ref MSG lpMsg);

        [DllImport("user32.dll")]
        private static extern IntPtr DispatchMessageW(ref MSG lpMsg);

        [DllImport("user32.dll")]
        private static extern bool PostThreadMessage(uint dwThreadId, uint msg, IntPtr wParam, IntPtr lParam);

        public static string GetClassName(IntPtr hWnd)
        {
            var className = new StringBuilder(256);
            GetClassNameW(hWnd, className, className.Capacity);
            return className.ToString();
        }

        public static string GetProcessPathFromHwnd(IntPtr hWnd)
        {
            GetWindowThreadProcessId(hWnd, out uint pid);
            var process = OpenProcess(ProcessAccessFlags.QueryLimitedInformation, false, (int)pid);
            if (process == IntPtr.Zero)
            {
                return string.Empty;
            }

            try
            {
                var buffer = new StringBuilder(1024);
                var size = buffer.Capacity;
                if (QueryFullProcessImageNameW(process, 0, buffer, ref size))
                {
                    return buffer.ToString();
                }
                return string.Empty;
            }
            finally
            {
                CloseHandle(process);
            }
        }

        public static bool CreateReplyWindow()
        {
            _wndProc = WndProcImpl;
            var hInstance = GetModuleHandle(null);
            var className = "ListaryArkePluginReply" + Process.GetCurrentProcess().Id;
            var wc = new WNDCLASSEXW
            {
                cbSize = (uint)Marshal.SizeOf<WNDCLASSEXW>(),
                lpfnWndProc = _wndProc,
                hInstance = hInstance,
                lpszClassName = className,
            };
            if (RegisterClassExW(ref wc) == 0 && Marshal.GetLastWin32Error() != ERROR_CLASS_EXISTS)
            {
                return false;
            }
            _replyWindow = CreateWindowExW(0, className, string.Empty, (uint)WS_POPUP, 0, 0, 0, 0,
                IntPtr.Zero, IntPtr.Zero, hInstance, IntPtr.Zero);
            return _replyWindow != IntPtr.Zero;
        }

        public static IntPtr ReplyWindow => _replyWindow;

        public static void RunMessageLoop()
        {
            var msg = new MSG();
            while (GetMessageW(out msg, IntPtr.Zero, 0, 0) > 0)
            {
                TranslateMessage(ref msg);
                DispatchMessageW(ref msg);
            }
        }

        public static void Quit(uint threadId)
        {
            PostThreadMessage(threadId, WM_QUIT, IntPtr.Zero, IntPtr.Zero);
        }

        public static void PrepareReply()
        {
            lock (ReplyGate)
            {
                _reply = null;
                ReplyEvent.Reset();
            }
        }

        public static bool WaitForReply(int milliseconds, out byte[] reply)
        {
            var got = ReplyEvent.WaitOne(milliseconds);
            lock (ReplyGate)
            {
                reply = _reply;
            }
            return got;
        }

        private static IntPtr WndProcImpl(IntPtr hWnd, uint msg, IntPtr wParam, IntPtr lParam)
        {
            if (msg == WM_COPYDATA)
            {
                var data = Marshal.PtrToStructure<COPYDATASTRUCT>(lParam);
                if (data.dwData.ToInt64() == ArkeClient.CopyDataId)
                {
                    if (data.cbData > 0)
                    {
                        var bytes = new byte[data.cbData];
                        Marshal.Copy(data.lpData, bytes, 0, (int)data.cbData);
                        lock (ReplyGate)
                        {
                            _reply = bytes;
                            ReplyEvent.Set();
                        }
                    }
                    return new IntPtr(1);
                }
            }
            return DefWindowProcW(hWnd, msg, wParam, lParam);
        }
    }
}
