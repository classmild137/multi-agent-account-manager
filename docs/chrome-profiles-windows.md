# Profil Chrome asli per akun Muse (Windows)

Perubahan ini membuat setiap akun **Muse · Meta** di Diehao memiliki profil
Google Chrome asli yang terpisah, bukan hanya WebView bawaan aplikasi.

## Cara kerja

1. Tambah akun Muse baru di Diehao. Di Windows, mode **login sekali**
   (single-login) menyala secara default: isi label/email akun, tanpa
   login di web bawaan aplikasi dan tanpa impor cookie. Panel kiri
   hanya daftar label untuk pindah akun (persen usage tidak ditampilkan
   untuk akun mode ini), dan satu-satunya login dilakukan sekali di
   panel Chrome kanan. Matikan toggle itu bila ingin alur lama
   (login manual/impor cookie di WebView plus profil Chrome).
2. Aplikasi otomatis membuat folder profil khusus akun itu di
   `%APPDATA%\…\chrome-profiles\<uuid-akun>\` (di dalam folder data aplikasi),
   lalu membuka Google Chrome asli dengan profil tersebut.
3. Chrome terbuka di halaman resmi ekstensi **Muse from Meta**
   (https://muse.ai/chrome-extension) plus tab muse.ai.
4. Sekali saja per akun: klik **Add to Chrome**, buka ekstensinya, login
   dengan akun Muse yang sama, selesaikan intro, dan aktifkan
   **Use this browser** bila diminta.
5. Setelah itu profil bersifat permanen. Secara default profil itu
   **nempel (docked) di panel kanan aplikasi**: panel kiri untuk pindah
   akun, panel kanan adalah Chrome profil akun terpilih, login di situ.
   Pindah akun menyembunyikan Chrome akun sebelumnya (tidak ditutup) dan
   menampilkan Chrome akun baru di posisi yang sama; membuka modal, grup
   chat, atau akun non-Muse menyembunyikan Chrome docked agar UI aplikasi
   tidak tertutup. Jendela mengikuti aplikasi saat digeser/di-resize/
   di-minimize. Bila jendela Chrome docked ditutup pengguna, ia tidak
   dibuka lagi otomatis sampai akun dipilih ulang atau tombol Chrome
   ditekan.
6. Di **Account settings** ada toggle docked vs jendela Chrome terpisah
   per akun. Tombol ikon Chrome di baris akun dan **Open dedicated
   Chrome** menghormati toggle itu; **Install / repair Muse extension**
   membuka lagi halaman instalasi ekstensi di profil yang sama.

Cookie, login Muse, ekstensi, dan riwayat tiap akun terisolasi penuh antar
profil, sama seperti membuat profil Chrome manual untuk tiap akun. Menghapus
akun dari Diehao juga menghapus folder profil Chrome-nya (tutup dulu Chrome
profil itu agar file tidak terkunci Windows).

## Batasan yang memang dari Chrome

- Chrome tidak mengizinkan aplikasi lain memasang ekstensi Chrome Web Store
  secara diam-diam ke profil biasa. Karena itu klik **Add to Chrome** dan
  login Muse di profil baru tetap sekali per akun dari pengguna; pembuatan
  profil dan pembukaan halaman instalasinya yang otomatis.
- Login di Diehao (WebView/protokol) dan login di profil Chrome adalah dua
  sesi terpisah. Itu konsekuensi isolasi profil: cookie Chrome terenkripsi
  dan tidak disalin keluar. Akun lama yang sudah login via WebView tetap
  perlu login sekali di profil Chrome-nya; akun baru mode login sekali
  tidak punya sesi WebView sama sekali.
- Pindah ke aplikasi lain / menu Start menyembunyikan Chrome docked;
  kembali ke Diehao menampilkannya lagi otomatis di panel kanan. Bila
  panel kanan kosong, ada tombol **Tampilkan panel Chrome akun ini**
  (juga klik akun terpilih atau ikon Chrome) untuk membawanya kembali.
- Tugas browser Muse berjalan di Chrome profil akun tersebut bila perintah
  dikirim dari sesi Muse akun itu (side panel ekstensi atau muse.ai di
  profil Chrome tersebut).

## Proxy per akun

Proxy akun tanpa kredensial (mis. `socks5://127.0.0.1:1080` dari proxy pool
lokal) diteruskan ke Chrome lewat `--proxy-server`. Proxy dengan
username/password sengaja **tidak** diteruskan lewat argumen proses (argumen
terlihat proses lokal lain dan Chrome tidak mendukung kredensial di
`--proxy-server`); aplikasi menampilkan peringatan dan Chrome dibuka memakai
jaringan sistem.

## Browser: Chrome, fallback Edge

Pilihan pertama Google Chrome. Bila Chrome tidak ditemukan di PC,
aplikasi otomatis memakai Microsoft Edge (ada di semua Windows, profil
standalone `--user-data-dir` yang sama, bisa memasang ekstensi Chrome
Web Store) dengan folder profil per akun yang sama dan mekanik docking
yang sama, jadi Muse tetap jalan di dalam aplikasi.

## Menemukan browser

Urutan pencarian: variabel lingkungan `DIEHAO_CHROME_PATH` (override
manual), folder instalasi standar Chrome lalu Edge di `Program Files`,
`Program Files (x86)`, dan `LocalAppData`, lalu registry App Paths
Windows untuk `chrome.exe` dan `msedge.exe`. Bila keduanya tidak ada,
pembuatan akun tetap berhasil dan aplikasi menampilkan pemberitahuan
untuk mencoba lagi dari pengaturan akun.

## Pindah akun langsung konek (pre-warm)

Saat aplikasi dibuka, semua akun Muse mode nempel (maksimal 8, akun aktif
duluan, bergiliran supaya CPU tidak melonjak) dijalankan Chrome/Edge-nya
di latar belakang dalam keadaan tersembunyi, jadi saat pindah akun,
Chrome akun itu sudah berjalan dan sudah konek — panel kanan langsung
berganti tanpa menunggu Chrome dibuka atau muse.ai dimuat ulang.
Jendela tersembunyi juga dijaga tetap bangun (flag anti-throttling
Chromium) supaya sesi Muse/ekstensinya tidak tidur. Konsekuensinya,
pemakaian RAM/CPU lebih besar karena tiap akun adalah proses browser
sendiri. Akun mode jendela terpisah dan akun yang jendelanya ditutup
manual dalam sesi ini tidak di-pre-warm.

## Sisa token / usage akun Chrome

Akun mode login sekali juga menampilkan sisa token di panel kiri sama
seperti akun WebView (Used % + batas mingguan). Caranya: aplikasi
memasang ekstensi pendamping kecil (Diehao Usage) di profil docked;
ekstensi itu membaca usage dari tab muse.ai yang sudah login di profil
itu sendiri dan mengirim hanya angka usage ke endpoint khusus
localhost (127.0.0.1) milik aplikasi dengan token per akun. Cookie/token
tidak pernah dikeluarkan dari profil dan tidak ada yang dikirim ke mana
pun selain request normal ke muse.ai dari profil tersebut dan laporan
angka usage ke aplikasi di PC yang sama. Profil tidak dijalankan dengan
flag remote-debugging/otomasi apa pun, jadi login akun Google
(Gmail/YouTube/login Muse via Google) di profil docked berjalan seperti
profil Chrome normal kapan saja. Usage muncul setelah login pertama di
profil itu, diperbarui berkala (±5 menit) selama tab muse.ai terbuka,
dan untuk akun yang di-pre-warm walau belum dipilih. Bila belum login,
panel kiri menampilkan status usage menunggu login, bukan angka palsu.

Panel Chrome akun aktif bersifat permanent-open: tidak disembunyikan saat
pencet Windows, buka menu Start, atau Alt-Tab ke aplikasi lain (aplikasi
lain menutupinya secara normal, panel tidak melayang di atas aplikasi
lain). Balik ke Diehao, panel sudah ada di tempatnya. Panel hanya
disembunyikan saat modal aplikasi terbuka, group chat/akun non-Muse
dipilih, atau saat pindah akun (berganti ke panel akun lain).

## Mode 24/7 dan jam tenang

Mode 24/7 (default menyala, toggle di Pengaturan umum) membuat Diehao
siap kerja sepanjang hari selama PC menyala:

- Di luar jam tenang: sistem dicegah sleep (layar boleh mati),
  Diehao otomatis start saat login Windows dan pre-warm akun, dan
  profil Chrome yang crash/ditutup otomatis dijalankan lagi dengan
  backoff (maksimal 5 percobaan) sambil memulihkan tab sebelumnya
  (`--restore-last-session`), termasuk setelah mati listrik.
- Jam tenang default 23:00–08:00 (bisa diubah di pengaturan):
  sleep/shutdown tidak dicegah dan watchdog tidak menjalankan ulang
  profil, menghormati jadwal PC mati malam hari.
- Saat PC benar-benar mati, profil Chrome lokal tidak bisa bekerja;
  pekerjaan malam hari harus jalan di cloud/tugas terjadwal Muse,
  atau di mini PC/VPS yang selalu menyala.
- Agar PC menyala sendiri setelah listrik kembali, aktifkan di
  BIOS/UEFI pengaturan "Restore on AC Power Loss / AC Back" ke
  Power On (aplikasi tidak bisa menyalakan PC yang mati), atau
  gunakan UPS. Aksi tutup lid/tombol power mengikuti pengaturan
  daya Windows.
