# Video Metadata Transfer for Samsung Galaxy

這款 Windows 桌面工具可以透過 HandBrakeCLI 壓縮 Samsung Galaxy 原片並補回拍攝資訊，也能將資訊直接複製到已轉換的 MP4。

**本專案由 Edwin Chu 獨立開發，與 Samsung Electronics 無隸屬關係，未獲 Samsung 授權或背書。** Samsung 和 Galaxy 名稱僅用於說明相容裝置。相關商標歸各自權利人所有。

## 下載 Windows x64 版 v2.0.1

[直接下載 EXE](https://github.com/edwinchu0711/video-metadata-transfer-for-samsung-galaxy/releases/download/v2.0.1/SamsungVideoMetadataTransfer-v2.0.1-windows-x64.exe) · [下載 ZIP](https://github.com/edwinchu0711/video-metadata-transfer-for-samsung-galaxy/releases/download/v2.0.1/VideoMetadataTransfer-v2.0.1-windows-x64.zip) · [SHA-256 檢查碼](https://github.com/edwinchu0711/video-metadata-transfer-for-samsung-galaxy/releases/download/v2.0.1/SHA256SUMS.txt)

- **EXE** 下載後雙擊即可執行，無需安裝或解壓縮。
- **ZIP** 包含相同的主程式、使用說明和授權文件。解壓縮後雙擊 `SamsungVideoMetadataTransfer.exe`。

兩種版本都能直接複製 MP4 拍攝資訊。壓縮影片需另行安裝 HandBrakeCLI。

[查看最新版本與更新說明](https://github.com/edwinchu0711/video-metadata-transfer-for-samsung-galaxy/releases/latest)

## 使用方式

「說明與關於」會顯示配對規則、可複製的拍攝資訊、使用步驟及介面框架授權資訊。影片清單會顯示每支影片的時長，檔名和成品預覽可選取複製，勾選影片後右下角會同步顯示已選支數與總時長。自訂後綴可直接編輯。

主畫面上方可切換「壓縮並複製資訊」和「複製資訊」。右上角「設定」可調整語言、深淺模式、十種主題顏色、轉檔工具及設定儲存。取消勾選「儲存設定」後，程式只用空白的 `settings.disabled` 記住停用狀態，先前儲存的設定檔可另外移除。移除設定檔後，這次使用期間暫停儲存，下次啟動會恢復原廠設定。

「影片設定」可選擇預設後綴 `_compressed`、自訂或不加後綴。自訂文字會直接加在副檔名之前，需要底線時請自行輸入。啟用儲存時，設定會寫入 `%LOCALAPPDATA%\SamsungVideo\preferences.txt`。

首次啟動時會依 Windows 顯示語言預選繁體中文或英文，確認後即可選擇資料夾。選擇原片資料夾後，程式會在背景掃描影片，補齊必要資料夾後即可開始。啟用儲存設定時，兩種模式分別記住各自的資料夾。可以點擊路徑或「瀏覽」改選資料夾。選擇會儲存在 `%LOCALAPPDATA%\SamsungVideo\folders.txt`。

### 壓縮並複製資訊

1. 請另行安裝 [HandBrakeCLI](https://handbrake.fr/downloads2.php)。程式會搜尋已儲存的路徑、程式所在資料夾、PATH 及 WinGet 安裝位置。也可在「設定」指定位置或按「重新載入」。轉檔時仍可調整介面設定，HandBrakeCLI 的路徑和重新載入會暫時鎖定。
2. 選擇「壓縮並複製資訊」，指定原片和成品資料夾。程式掃描第一層的 MP4 和 MOV。
3. 在「影片設定」選擇「系統偵測」（預設）、原始設定或 HandBrake 內建預設。系統偵測依每支影片的編碼、位元深度和解析度選擇編碼器與畫質。七段畫質滑桿預設為第 4 段，向右提高畫質，向左縮小檔案。可以調整輸出格式、編碼器、解析度上限、幀率上限和畫質。按單支影片旁的「設定」可覆寫個別欄位，其他欄位沿用整批設定。
   - 「編碼預設」（Encoder Preset）和「編碼微調」（Encoder Tune）會列出目前編碼器支援的選項。使用旁邊的「說明」查看速度、壓縮效率及素材類型的建議。整批使用多種編碼器時，請先指定一個編碼器，或在單支影片設定中調整。
   - 系統偵測預設使用 Intel QSV 和 AMD VCE 的 `quality`、x264、x265、NVIDIA NVENC 及 VP8／VP9 的 `slow`，以及 SVT-AV1 的 `4`。這些設定可能增加轉檔時間。可手動選擇其他預設。
4. 確認檔名和勾選項目，再按「開始處理」。可點擊原片檔名、原片大小或時長標題切換排序。開始後會固定處理順序。滑鼠移到原片檔名可查看影片和可辨識的拍攝資訊。轉檔期間可暫停或繼續，底部顯示已用時間和預計剩餘時間。總進度依勾選影片的時長加權，並計入目前影片的壓縮百分比。若無法取得部分影片的時長，會用其他影片的平均時長估算。轉換後大小旁的百分比代表成品占原片大小的比例。已有同名成品會跳過。若資訊寫入失敗，會保留通過掃描的壓縮片並顯示原因。

HandBrakeCLI 1.12.0 支援 MP4、MOV、MKV 和 WebM。MP4 和 MOV 使用原有的拍攝資訊寫入方式，MKV 和 WebM 使用標籤。相簿是否能顯示這些標籤取決於裝置和播放器。MP4 寫入時可能同時需要約兩倍壓縮片大小的空間，並會把影片索引移到檔尾。

### 複製資訊

此模式可直接使用，無需 HandBrakeCLI。

1. 選擇原片和壓縮片資料夾。程式只掃描資料夾第一層的 MP4。預設另存成品，需指定成品資料夾。
2. 確認檔名相同，或壓縮片檔名已加上 `_compressed`。勾選要處理的影片，按「開始處理」。
3. 另存時會跳過同名成品。若要保留壓縮片的檔名和位置，可在「影片設定」選擇「直接覆蓋壓縮片」，勾選影片並確認覆蓋。程式會在同一資料夾寫入暫存檔，驗證成功後才替換壓縮片。覆蓋無法復原，也不會另存備份。

程式會補回原片的拍攝時間、可辨識的時區、機型、鏡頭和位置資訊。Samsung 的 `smta` 包含原片縮圖，剪輯後的畫面可能與縮圖不同。成品沿用壓縮片的影音資料、尺寸和旋轉設定。支援含 Samsung 拍攝資料的一般非分段 MP4。

**分享成品前請確認位置資訊和縮圖。** 原片中的 GPS 座標或已剪掉的畫面仍可能出現在成品的中繼資料裡。

## 從原始碼建置

在 Windows x64 安裝 Rust stable MSVC、Visual Studio C++ 建置工具和 Windows SDK。雙擊 `Build.cmd` 會用 Cargo 依照 `Cargo.lock` 建置並更新 `SamsungVideoMetadataTransfer.exe`。首次建置需下載相依套件。

- `ui/app.slint`、`ui/dialogs.slint`、`ui/theme.slint` 定義 Slint（Fluent 風格）桌面介面與深淺色主題。
- `src/main.rs` 管理應用程式狀態、Slint 事件綁定及資料夾設定。
- `src/batch.rs` 負責配對、批次設定、狀態和背景處理。
- `src/controls.rs` 管理預設及單支影片的設定與畫質說明。
- `src/handbrake.rs` 負責呼叫 HandBrakeCLI、回報進度及掃描成品。
- `src/pipeline.rs` 串接壓縮、寫入、驗證和另存。
- `src/matroska.rs` 負責 MKV 和 WebM 標籤。
- `src/mp4.rs` 負責讀寫 MP4 和成品驗證。
- `tests/roundtrip.rs` 使用 S25 樣本和 Python 參考成品比對。測試影片和參考檔需自行提供。執行前將 `SAMSUNG_TEST_FILES` 設為包含 input 和 out 的資料夾，將 `SAMSUNG_TEST_REFERENCE` 設為參考成品完整路徑，再執行 `cargo test --release --test roundtrip -- --ignored`。

## 授權

本專案原始碼採用 [MIT License](LICENSE)。使用者介面採用 [Slint](https://slint.dev/)，桌面版依 Slint Royalty-Free License（免權利金桌面授權，程式內「說明與關於」附有官方 `AboutSlint` 署名）或 GPLv3 授權使用。其他相依套件與字型授權列於 [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)。
