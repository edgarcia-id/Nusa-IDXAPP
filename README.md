<p align="center"><img src="assets/nusa-idxapp.png" width="92" height="92" alt="Ikon Nusa IDXAPP"></p>

# Nusa IDXAPP untuk trading Indodax di Windows

**Nusa IDXAPP adalah terminal desktop sumber terbuka berbasis Rust untuk memantau pasar kripto dan mengelola perdagangan spot di Indodax.** Lihat grafik candlestick, buku order, pair favorit, lonjakan volume, dan berita aset. Sambungkan akun untuk melihat riwayat pembelian, harga beli rata-rata, dan estimasi laba atau rugi posisi yang masih dipegang. Proyek independen ini memakai antarmuka berbahasa Indonesia dan mendukung pesanan limit pada pair IDR dan USDT yang tersedia di Indodax.

## Tampilan aplikasi

![Terminal Nusa IDXAPP di Windows dengan grafik BTC/IDR dan buku order yang menampilkan harga, jumlah aset, serta total rupiah](assets/screenshots/terminal.jpg)

Terminal dengan grafik candlestick BTC/IDR dan buku order beli dan jual. Tampilan ini dapat dibuka tanpa API Key.

## Daftar isi

- [Tampilan aplikasi](#tampilan-aplikasi)
- [Instalasi Windows](#instalasi-windows)
- [Cara menggunakan](#cara-menggunakan)
  - [Riwayat pembelian, harga rata-rata, dan PnL](#riwayat-pembelian-harga-rata-rata-dan-pnl)
- [Menghubungkan API Key Indodax](#menghubungkan-api-key-indodax)
- [Pertanyaan umum](#pertanyaan-umum)
- [Membangun dari kode sumber](#membangun-dari-kode-sumber)
- [Sumber data dan privasi](#sumber-data-dan-privasi)
- [Bantuan](#bantuan)
- [Lisensi](#lisensi)

## Instalasi Windows

Untuk menjalankan Nusa IDXAPP v0.3.0, ikuti [langkah build Windows x64](#membangun-dari-kode-sumber), lalu buka `target\release\nusa-idxapp.exe`. Executable dapat dibuka langsung dari File Explorer. Gunakan koneksi internet untuk memuat data pasar dan berita.

Paket siap pakai, jika tersedia, dapat diunduh dari bagian **Assets** pada halaman [GitHub Releases](https://github.com/edgarcia-id/Nusa-IDXAPP/releases).

## Cara menggunakan

| Tampilan | Yang dapat Anda lakukan |
| --- | --- |
| **Terminal** | Cari aset berdasarkan nama atau simbol, pilih pair, lalu saring pasar berdasarkan IDR atau USDT. Lihat harga terakhir, perubahan, volume, harga tertinggi dan terendah 24 jam, serta selisih harga beli dan jual terbaik (spread). Buka **Order book** untuk melihat harga, jumlah aset, dan total rupiah pada setiap level beli dan jual. |
| **Grafik harga** di Terminal | Pilih rentang 1 jam, 4 jam, 1 hari, atau 7 hari. Arahkan kursor ke sebuah candlestick untuk melihat harga buka, tertinggi, terendah, dan tutup (OHLC), serta volume dalam satuan aset. |
| **Favorit** di Terminal dan Berita | Klik bintang di samping pair, lalu aktifkan filter **Favorit**. Penandaan berlaku per pair. Anda dapat menyimpan BTC/IDR dan BTC/USDT secara terpisah. |
| **Pemindai volume** | Lihat pair dengan lonjakan nilai transaksi, rasio terhadap acuan, jumlah transaksi, perubahan harga, dan waktu akhir jendela. Klik pair hasil pemindaian untuk membukanya di Terminal. |
| **Berita** | Pilih pair untuk melihat judul terkait aset utamanya. Nama penerbit dan tanggal terbit ditampilkan jika tersedia. Klik judul untuk membuka artikel di browser, atau pilih **Perbarui berita** untuk mengambil hasil baru. |
| **Akun & pesanan** | Klik aset di daftar saldo untuk melihat riwayat pembelian, harga rata-rata, dan PnL belum terealisasi pada pair terpilih. Tab **Pesanan terbuka** menampilkan pesanan aktif dan opsi peninjauan pembatalan. |

### Riwayat pembelian, harga rata-rata, dan PnL

1. Buka **Akun & pesanan**, pilih **Trade API 2.0**, lalu hubungkan API Key **V2** dengan izin **Reading**. Izin tersebut cukup untuk membuka riwayat.
2. Klik aset di daftar **Saldo**. Jika aset punya beberapa pair, gunakan menu pair di samping tab. Di **Posisi & riwayat**, panel **Estimasi posisi spot** menampilkan **Rata-rata modal beli**, **Harga terakhir**, **Nilai pasar posisi**, dan **P/L belum terealisasi**. Pesanan yang masih aktif tersedia di **Pesanan terbuka**.
3. **Riwayat transaksi** menampilkan pembelian saat pertama dibuka. Pilih **Jual** atau **Semua** untuk mengubah filter. Gunakan **Sebelumnya** dan **Berikutnya** untuk berpindah halaman, masing-masing hingga 20 transaksi. Setiap baris menunjukkan satu eksekusi, termasuk pengisian sebagian, beserta waktu, harga, jumlah, nilai, dan biaya jika tersedia.

Aplikasi memuat data terbaru lebih dulu dan menelusuri hingga **364 hari** dalam jendela maksimal tujuh hari per permintaan. Jika pemuatan terhenti, klik **Perbarui akun** untuk mencoba lagi. [Dokumentasi riwayat eksekusi Indodax](https://github.com/btcid/indodax-official-api-docs/blob/master/INDODAX-TradeAPI-2-Private.md#trade-history)

Harga beli rata-rata adalah biaya perolehan posisi tersisa dibagi jumlah asetnya. Aplikasi menggunakan rata-rata tertimbang, memasukkan biaya beli yang dapat dihitung dari data Indodax, dan mengurangi modal secara proporsional saat aset dijual. PnL belum terealisasi adalah nilai posisi pada harga terakhir dikurangi biaya perolehan. Persentasenya dihitung terhadap biaya perolehan. Misalnya, jika modal posisi Rp1.000.000 dan nilai pasarnya Rp1.120.000, estimasi PnL-nya **+Rp120.000 (+12%)** sebelum perkiraan biaya jual. Nominal mengikuti mata uang pair, seperti IDR atau USDT.

### Membaca sinyal lonjakan volume

Pemindai membandingkan nilai transaksi yang sudah tereksekusi dalam satu jendela selesai dengan rata-rata enam jendela berdurasi sama pada pair tersebut. Pengaturan awal memakai jendela **5 menit**, rasio minimal **3×**, minimal **5 transaksi**, dan nilai minimal **Rp1.000.000** atau **65 USDT** sesuai mata uang pair. Saat acuan bernilai nol, hasil diberi label **Acuan nol** dan tetap mengikuti ambang jumlah serta nilai transaksi. Ubah pengaturan di **Pemindai volume**, lalu klik **Terapkan**.

Pair diperiksa bergiliran melalui API publik. Pemindai memerlukan riwayat yang cukup sebelum menampilkan sinyal. Lonjakan volume menunjukkan perubahan aktivitas pasar. Kesimpulan tentang arah harga atau niat pelaku pasar memerlukan bukti tambahan.

## Menghubungkan API Key Indodax

1. Buat API Key dan API Secret di menu **Trade API** pada situs Indodax. Pilih V2 untuk fitur riwayat eksekusi. [Panduan resmi integrasi API Indodax](https://help.indodax.com/hc/id/articles/5315217255833-Bagaimana-Cara-Mengintegrasikan-API-INDODAX)
2. Aktifkan **Reading** untuk akses saldo, pesanan, dan riwayat eksekusi pada V2. Tambahkan **Spot Trading** jika ingin membuat dan membatalkan pesanan. Biarkan izin penarikan dana nonaktif.
3. Di Nusa IDXAPP, buka **Akun & pesanan**. Pilih **Trade API 2.0** untuk key V2 atau **API lama (TAPI)** untuk key V1. Masukkan API Key dan API Secret, lalu klik **Hubungkan**.
4. Di **Terminal**, pilih pair aktif dan buka **Transaksi**. Pilih **Beli** atau **Jual**, lalu isi harga per unit dan jumlah aset. Gunakan titik untuk desimal, seperti 0.01, dan ikuti minimum serta kelipatan yang ditampilkan.
5. Klik **Tinjau pesanan** untuk memeriksa pair, sisi, harga, jumlah, dan perkiraan nilai sebelum biaya. **Kirim pesanan** mengirim limit order ke akun Indodax Anda. Jika hasil pengiriman belum diketahui, periksa pesanan di Indodax sebelum mencoba lagi.

## Pertanyaan umum

### Apakah Nusa IDXAPP bisa digunakan tanpa API Key Indodax?

Ya. Daftar pasar, candlestick, buku order, favorit, pemindai volume, dan berita tersedia tanpa API Key. Koneksi akun diperlukan untuk membaca saldo, riwayat eksekusi, dan pesanan pribadi, serta untuk mengirim atau membatalkan pesanan.

### Mengapa rata-rata modal beli atau PnL belum tampil?

Keduanya bergantung pada riwayat eksekusi yang memadai dan jumlah aset yang cocok dengan total saldo tersedia dan tertahan. Pembelian melalui pair lain, deposit, penarikan, hadiah, atau transaksi di luar periode yang dimuat dapat membuat biaya perolehan tidak tersedia. Untuk aset yang dipakai sebagai mata uang pembayaran pada pair lain, seperti USDT, aplikasi tetap menampilkan riwayat pair yang dipilih. Harga terakhir juga harus tersedia agar PnL bisa dihitung.

### Seberapa sering buku order Indodax diperbarui?

Nusa IDXAPP mengambil buku order pair terpilih melalui REST sekitar setiap 7 detik. Panel **Order book** menampilkan waktu pengambilan terakhir dalam WIB. [Dokumentasi buku order Indodax](https://github.com/btcid/indodax-official-api-docs/blob/master/INDODAX-TradeAPI-2-Public.md#order-book)

### Bagaimana total rupiah di order book dihitung?

Total tiap baris adalah harga dikali jumlah aset pada level harga tersebut, dibulatkan ke rupiah terdekat. Untuk pair USDT, total rupiah adalah estimasi berdasarkan harga terakhir USDT/IDR dari Indodax. Jika harga konversi belum tersedia, kolom total menampilkan tanda pisah (`—`).

### Pair apa saja yang bisa diperdagangkan?

Daftar pair mengikuti data pasar dari Indodax, termasuk pair dengan mata uang IDR dan USDT. Pengiriman pesanan mengikuti status pasar, izin API Key, dan aturan minimum serta kelipatan untuk pair tersebut.

### Di mana favorit tersimpan?

Favorit disimpan per profil Windows di folder **%LOCALAPPDATA%\Nusa IDXAPP\favorites**. Pair yang sudah dibintangi akan muncul lagi saat aplikasi dibuka dengan profil yang sama.

## Membangun dari kode sumber

Siapkan Git, Rust stable dengan toolchain Windows x64 MSVC, dan Visual Studio atau Visual Studio Build Tools dengan workload **Desktop development with C++** serta Windows SDK. [Instalasi Rust](https://rustup.rs/) · [Prasyarat MSVC untuk Rust](https://rust-lang.github.io/rustup/installation/windows-msvc.html)

Buka PowerShell dan jalankan perintah berikut.

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc
git clone https://github.com/edgarcia-id/Nusa-IDXAPP.git
Set-Location Nusa-IDXAPP
cargo +stable-x86_64-pc-windows-msvc build --locked --release
.\target\release\nusa-idxapp.exe
```

Jika menggunakan arsip kode sumber, ekstrak arsip dan jalankan langkah build dari folder yang berisi **Cargo.toml**.

Jalankan pengujian lokal dengan perintah berikut.

```powershell
cargo +stable-x86_64-pc-windows-msvc test --locked
```

Pengujian tambahan yang membaca API publik Indodax dan RSS publik memerlukan koneksi internet.

```powershell
cargo +stable-x86_64-pc-windows-msvc test --locked --release -- --include-ignored
```

## Sumber data dan privasi

- **Data pasar.** Daftar pair, ringkasan 24 jam, buku order, transaksi publik, dan grafik harga bersumber dari Indodax. [REST publik](https://github.com/btcid/indodax-official-api-docs/blob/master/Public-RestAPI.md) · [Trade API 2.0 publik](https://github.com/btcid/indodax-official-api-docs/blob/master/INDODAX-TradeAPI-2-Public.md) · [Implementasi riwayat grafik](src/exchange.rs)
- **Akun.** API Key, API Secret, saldo, dan riwayat eksekusi berada di memori selama sesi. API Secret dipakai di perangkat untuk membuat tanda tangan permintaan. API Key dan tanda tangan dikirim melalui HTTPS ke Indodax. [Trade API V1](https://github.com/btcid/indodax-official-api-docs/blob/master/Private-RestAPI.md) · [Trade API V2](https://github.com/btcid/indodax-official-api-docs/blob/master/INDODAX-TradeAPI-2-Private.md)
- **Berita.** Aplikasi mencocokkan nama dan simbol aset dengan judul RSS dari penerbit seperti CoinDesk, Cointelegraph, dan Decrypt, serta hasil pencarian Google News. Hasil Google News diberi penanda di daftar. Pencarian berita menggunakan nama dan simbol aset. [Implementasi sumber berita](src/news.rs)

## Bantuan

Laporkan kendala melalui GitHub Issues. Sertakan versi aplikasi, langkah untuk mengulangi masalah, dan pesan kesalahan setelah menyamarkan kredensial. [Buka Issues Nusa IDXAPP](https://github.com/edgarcia-id/Nusa-IDXAPP/issues)

## Lisensi

Nusa IDXAPP didistribusikan di bawah lisensi MIT. [Teks lisensi](LICENSE) · [Aset ikon](assets/README.md)
