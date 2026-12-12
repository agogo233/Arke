# Listary plugin for Arke

A [Listary](https://www.listary.com) file application plugin for Arke. It lets Listary read the
folder an Arke window shows and ask Arke to open a folder, in a new tab or the current one, with
a file selected. The plugin talks to Arke through the [integration API](../../docs/integration.md)
(window messages); it only reads and navigates, it never changes files.

## Build

Windows only. The project targets .NET Framework 4.8.

```
dotnet build -c Release
```

The result is in `bin/Release/net48/`.

## Deploy

Copy the whole `bin/Release/net48` folder (the plugin, `ListaryPluginManifest.json`, `Icon.png`
and the Listary interface assembly) into Listary's `FileAppPlugins` folder, restart Listary, and
enable the plugin in Options → Integration → File applications.

## Verify

Run Listary's `Listary.FileAppPlugin.DevTools.exe` from the Listary folder: the Arke window is
recognised when its class is `ArkeWindow` and its process is `arke.exe`, and the "open folder"
action sends an `open` request to it.

## Limits

- `GetCurrentFolder` reports the active tab's active pane of the bound window; split views and
  inactive tabs are not listed.
- Non-folder locations (Home, Recycle Bin, search results, remote servers, pages) report no
  folder.
- `open` takes full paths only; relative paths are refused.
- The current folder is read when Listary asks; an `open` applies right after the answer, so a
  read immediately after an open may still show the old folder.
- Windows does not let a non-admin process message an admin one: if Arke runs as administrator
  and Listary does not, requests fail and the plugin reports no folder / refuses to open.
