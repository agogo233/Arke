---
default: patch
---

"Extract to name\" no longer adds a second folder when the archive is already a single folder: its contents go straight into "name\". RAR sets named with WinRAR's "last number + 1" rule (such as `name.1.rar` and `name.2.rar`) now extract with all their volumes, and on Windows 10, extracting a RAR, 7z or xz / bzip2 / zstd tar archive says Windows 10 doesn't support the format, instead of suggesting the file may be damaged; "Open with default app" next to it hands the file to the program Windows has for it. (#450) (#858)

<!-- zh-TW -->
「解壓縮到「名稱\」」遇到本身只有單一頂層資料夾的壓縮檔時，不再多包一層，內容直接放進「名稱\」。依 WinRAR「最後一組數字加一」命名的 RAR 分割檔（例如 `name.1.rar`、`name.2.rar`）現在能連同所有分卷一起解壓縮；在 Windows 10 解壓縮 RAR、7z 或 xz／bzip2／zstd 的 tar 時，訊息會直接說明 Windows 10 不支援這個格式，不再暗示檔案可能損毀，旁邊的「用預設應用程式開啟」會交給 Windows 為它設定的程式。 (#450) (#858)

<!-- zh-CN -->
“解压到“名称\””遇到本身只有单个顶层文件夹的压缩包时，不再多套一层，内容直接放进“名称\”。按 WinRAR“最后一组数字加一”命名的 RAR 分卷（例如 `name.1.rar`、`name.2.rar`）现在可以连同所有分卷一起解压；在 Windows 10 解压 RAR、7z 或 xz／bzip2／zstd 的 tar 时，提示会直接说明 Windows 10 不支持这个格式，不再暗示文件可能损坏，旁边的“用默认应用打开”会交给 Windows 为它设置的程序。 (#450) (#858)
