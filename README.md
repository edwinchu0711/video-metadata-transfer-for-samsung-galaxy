# Video Metadata Transfer for Samsung Galaxy

這款 Windows 桌面工具將 Samsung Galaxy 原片的拍攝資訊複製到已轉換的 MP4，讓你在相簿中查看原本的拍攝日期、手機型號和鏡頭資訊。程式另存成品，保留轉換後的影音內容，不需重新編碼。

**本專案由 Edwin Chu 獨立開發，與 Samsung Electronics 無隸屬關係，未獲 Samsung 授權或背書。** Samsung 和 Galaxy 名稱僅用於說明相容裝置。相關商標歸各自權利人所有。

## 下載 Windows 版

從 [GitHub Releases](https://github.com/edwinchu0711/video-metadata-transfer-for-samsung-galaxy/releases/latest) 下載 `VideoMetadataTransfer-v1.0.0-windows-x64.zip`，解壓縮後雙擊 `SamsungVideoMetadataTransfer.exe`。可用同一頁的 `SHA256SUMS.txt` 核對下載檔案。

## 使用方式

「說明」會顯示配對規則、可複製的拍攝資訊和使用步驟。影片清單中的檔名和成品預覽可選取複製。自訂後綴可直接編輯。

右上角可切換繁體中文或 English，外觀可跟隨系統或固定為淺色、深色。檔名後綴可選預設 `_compressed`、自訂或不加後綴。自訂文字會直接加在副檔名之前，需要底線時請自行輸入。設定儲存在 `%LOCALAPPDATA%\SamsungVideo\preferences.txt`。

首次啟動會嘗試使用上一層的 `input`、`out` 和 `output`。可以點擊路徑或「瀏覽」改選三個不同的資料夾。選擇會儲存在 `%LOCALAPPDATA%\SamsungVideo\folders.txt`。

1. 選擇原片、已壓縮影片和成品資料夾。程式只掃描資料夾第一層的 MP4。
2. 確認檔名相同，或壓縮片檔名已加上 `_compressed`。勾選要處理的影片，按「開始處理」。
3. 開啟成品資料夾。檔名例如 `20261202_215804_compressed.mp4`。已有成品會跳過，重做前請先移走舊成品。

程式會補回原片的拍攝時間、可辨識的時區、機型、鏡頭和位置資訊。Samsung 的 `smta` 包含原片縮圖，剪輯後的畫面可能與縮圖不同。成品沿用壓縮片的影音資料、尺寸和旋轉設定。支援含 Samsung 拍攝資料的一般非分段 MP4。

**分享成品前請確認位置資訊和縮圖。** 原片中的 GPS 座標或已剪掉的畫面仍可能出現在成品的中繼資料裡。

## 從原始碼建置

在 Windows x64 安裝 Rust stable MSVC、Visual Studio C++ 建置工具和 Windows SDK。雙擊 `Build.cmd` 會用 Cargo 依照 `Cargo.lock` 建置並更新 `SamsungVideoMetadataTransfer.exe`。首次建置需下載相依套件。

- `src/main.rs` 管理介面及資料夾設定。
- `src/batch.rs` 負責配對、狀態和背景處理。
- `src/mp4.rs` 負責讀寫 MP4 和成品驗證。
- `tests/roundtrip.rs` 使用 S25 樣本和 Python 參考成品比對。測試影片和參考檔需自行提供。執行前將 `SAMSUNG_TEST_FILES` 設為包含 input 和 out 的資料夾，將 `SAMSUNG_TEST_REFERENCE` 設為參考成品完整路徑，再執行 `cargo test --release --test roundtrip -- --ignored`。

## 授權

本專案採用 [MIT License](LICENSE)。Windows 版的相依套件與字型授權列於 [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt)。
