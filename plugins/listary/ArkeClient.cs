using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Text;
using System.Threading;
using System.Web.Script.Serialization;
using Listary.FileAppPlugin;
using Microsoft.Extensions.Logging;

namespace Listary.FileAppPlugin.Arke
{
    internal static class ArkeClient
    {
        internal const long CopyDataId = 0x454B_5241;

        private const uint SendTimeoutMs = 5000;
        private const int ReplyWaitMs = 6000;
        private const int PumpStartMs = 3000;

        private const string StateRequest = "{\"v\":1,\"cmd\":\"state\",\"selection\":false}";

        private static readonly object Gate = new object();
        private static readonly ManualResetEvent PumpReady = new ManualResetEvent(false);
        private static readonly JavaScriptSerializer Serializer = new JavaScriptSerializer();

        private static IFileAppPluginHost _host;
        private static Thread _pump;

        internal static bool Init(IFileAppPluginHost host)
        {
            _host = host;
            if (_pump != null && _pump.IsAlive)
            {
                return Win32Utils.ReplyWindow != IntPtr.Zero;
            }
            PumpReady.Reset();
            _pump = new Thread(PumpLoop)
            {
                IsBackground = true,
                Name = "arke-listary-reply-window",
            };
            _pump.Start();
            if (!PumpReady.WaitOne(PumpStartMs))
            {
                return false;
            }
            return Win32Utils.ReplyWindow != IntPtr.Zero;
        }

        internal static void Shutdown()
        {
            if (_pump == null || !_pump.IsAlive)
            {
                return;
            }
            _host = null;
            Win32Utils.Quit((uint)_pump.ManagedThreadId);
            _pump.Join(2000);
        }

        internal static string GetCurrentFolder(IntPtr target)
        {
            var reply = Ask(target, StateRequest);
            if (reply == null)
            {
                return string.Empty;
            }
            var root = Parse(reply);
            if (root == null)
            {
                return string.Empty;
            }
            if (!root.TryGetValue("windows", out var windowsValue))
            {
                return string.Empty;
            }
            var windows = windowsValue as object[];
            if (windows == null)
            {
                return string.Empty;
            }
            foreach (var window in windows)
            {
                var windowDict = window as Dictionary<string, object>;
                if (windowDict == null)
                {
                    continue;
                }
                if (!windowDict.TryGetValue("hwnd", out var hwnd) || !HwndMatches(hwnd, target))
                {
                    continue;
                }
                if (!windowDict.TryGetValue("tabs", out var tabsValue))
                {
                    return string.Empty;
                }
                var tabs = tabsValue as object[];
                if (tabs == null)
                {
                    return string.Empty;
                }
                foreach (var tab in tabs)
                {
                    var tabDict = tab as Dictionary<string, object>;
                    if (tabDict == null || !tabDict.TryGetValue("active", out var tabActive) || tabActive as bool? != true)
                    {
                        continue;
                    }
                    if (!tabDict.TryGetValue("panes", out var panesValue))
                    {
                        return string.Empty;
                    }
                    var panes = panesValue as object[];
                    if (panes == null)
                    {
                        return string.Empty;
                    }
                    foreach (var pane in panes)
                    {
                        var paneDict = pane as Dictionary<string, object>;
                        if (paneDict == null || !paneDict.TryGetValue("active", out var paneActive) || paneActive as bool? != true)
                        {
                            continue;
                        }
                        var location = null as Dictionary<string, object>;
                        if (paneDict.TryGetValue("location", out var locationValue))
                        {
                            location = locationValue as Dictionary<string, object>;
                        }
                        if (location != null
                            && location.TryGetValue("kind", out var kind) && kind as string == "folder"
                            && location.TryGetValue("path", out var folder))
                        {
                            return folder as string ?? string.Empty;
                        }
                        return string.Empty;
                    }
                }
            }
            return string.Empty;
        }

        internal static bool Open(IntPtr target, string path, bool newTab)
        {
            if (string.IsNullOrWhiteSpace(path) || !Path.IsPathRooted(path))
            {
                Log("ignoring a request to open a path that is not a full path: {path}", path);
                return false;
            }
            var request = new Dictionary<string, object>
            {
                ["v"] = 1,
                ["cmd"] = "open",
                ["path"] = path,
                ["new_tab"] = newTab,
            };
            var reply = Ask(target, Serializer.Serialize(request));
            if (reply == null)
            {
                return false;
            }
            var root = Parse(reply);
            if (root == null)
            {
                return false;
            }
            if (root.TryGetValue("ok", out var ok) && ok as bool? == true)
            {
                return true;
            }
            Log("Arke rejected the open request: {reply}", reply);
            return false;
        }

        private static string Ask(IntPtr target, string json)
        {
            var host = _host;
            if (host == null)
            {
                return null;
            }
            var data = Encoding.UTF8.GetBytes(json);
            lock (Gate)
            {
                Win32Utils.PrepareReply();
                var result = host.SendCopyData(target, Win32Utils.ReplyWindow, new IntPtr(CopyDataId), data, (uint)data.Length, SendTimeoutMs);
                if (result == IntPtr.Zero || Win32Utils.ReplyWindow == IntPtr.Zero)
                {
                    Log("Arke did not answer the request on {hwnd}", target.ToString("X"));
                    return null;
                }
                if (!Win32Utils.WaitForReply(ReplyWaitMs, out var reply) || reply == null)
                {
                    Log("no reply from Arke on {hwnd}", target.ToString("X"));
                    return null;
                }
                return Encoding.UTF8.GetString(reply);
            }
        }

        private static Dictionary<string, object> Parse(string reply)
        {
            try
            {
                return Serializer.DeserializeObject(reply) as Dictionary<string, object>;
            }
            catch (Exception)
            {
                return null;
            }
        }

        private static bool HwndMatches(object raw, IntPtr target)
        {
            var text = raw as string;
            if (text == null)
            {
                return false;
            }
            var hex = text.StartsWith("0x", StringComparison.OrdinalIgnoreCase) ? text.Substring(2) : text;
            return long.TryParse(hex, NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var value)
                && value == target.ToInt64();
        }

        private static void PumpLoop()
        {
            try
            {
                Win32Utils.CreateReplyWindow();
            }
            finally
            {
                PumpReady.Set();
            }
            Win32Utils.RunMessageLoop();
        }

        private static void Log(string message, params object[] args)
        {
            _host?.Logger?.LogWarning(message, args);
        }
    }
}
