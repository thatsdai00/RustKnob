<div align="center">

<img src="docs/img/hero.png" alt="RustKnob: a Dynamic Island for Windows" width="100%">

<br>

<a href="https://github.com/thatsdai00/RustKnob/releases/latest"><img src="docs/img/download.png" alt="Download Releases" width="380"></a>

<sub>Windows 10 and 11 · one 0.6 MB file · no installer, no admin rights</sub>

</div>

<br>

<img src="docs/img/stats.png" alt="0.6 MB, about 0% CPU idle, 100 FPS, no telemetry" width="100%">

<br>

## Everything, in one capsule

<table>
<tr>
<td width="50%"><img src="docs/img/card-volume.png" alt="Volume capsule and knob"></td>
<td width="50%"><img src="docs/img/card-media.png" alt="Pinned media with cover and visualizer"></td>
</tr>
<tr>
<td width="50%"><img src="docs/img/card-upload.png" alt="Drop to upload"></td>
<td width="50%"><img src="docs/img/card-screenshot.png" alt="Screenshots"></td>
</tr>
<tr>
<td width="50%"><img src="docs/img/card-notify.png" alt="Notifications"></td>
<td width="50%"><img src="docs/img/card-settings.png" alt="Settings in dark and light"></td>
</tr>
<tr>
<td width="50%"><img src="docs/img/card-mouse.png" alt="Gaming mouse: connected, charging, DPI, battery warnings"></td>
<td width="50%"></td>
</tr>
</table>

<br>

## In motion

https://github.com/user-attachments/assets/72b16687-b600-4464-982f-e8e94bb795a8

<sub>Every capsule in the video is drawn by RustKnob's own renderer. Music: "Night Owl" by Broke For Free, [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/).</sub>

<p align="center">
  <img src="docs/img/song-change.png" alt="A song change in the pinned capsule" width="88%">
</p>
<p align="center">
  <img src="docs/img/knob-morph.png" alt="The volume capsule turning into a knob" width="42%">
</p>

<br>

## Get it

1. **Download** `RustKnob.exe` from the [latest release](https://github.com/thatsdai00/RustKnob/releases/latest).
2. **Double-click it.** A small setup capsule drops from the top of the screen. Pick *Start with Windows*, *Update automatically*, a language and a theme, then press **Install**.
3. **Done.** It installs for your user only and starts. The icon sits next to the clock (Windows 11 may hide it behind `^`: drag it out).

SmartScreen may say "unknown publisher" because the exe is not code-signed: *More info → Run anyway*. *Just run* starts it from where it is, without installing.

### Always current

RustKnob checks this repository's [releases](https://github.com/thatsdai00/RustKnob/releases) now and then. A newer `RustKnob.exe` is downloaded, **checked against the SHA-256 GitHub publishes for that file**, installed over the old one when nothing is going on, and started again. Your settings stay. Turn it off any time under *Update automatically*, or press *Check for updates* in settings to look (and install) right now. Double-clicking a newer exe over an older install offers **Update** too.

<br>

## What you can do

| | |
|---|---|
| **Volume** | Double-click the middle mouse button (or `Ctrl+Alt+K`). Scroll: the capsule turns into a round **knob**, and the page behind does not scroll. Volume keys use it instead of Windows' popup. |
| **Media** | Song changes show title and artist. Mouse back/forward, left click and right click over the capsule control playback; the side buttons work in a wider area around it. |
| **Pin media** | The capsule stays while music plays, like a Live Activity: cover, title, artist, and a **real spectrum visualizer** that takes the cover's color. It hears what the speakers play and by default moves to the rhythm, bouncing on bass hits (a switch under Media goes back to plain levels). Song changes animate. Optional **synced lyrics** ([LiriQo](https://github.com/AlFarrizi-Studio/LiriQo), with [LRCLIB](https://lrclib.net) as backup) appear under the title, line by line. The **word-by-word** mode (*beta*, its own switch in settings) lights each word as it is sung, like Apple Music, when the song has word timing. It fades when the pointer comes near, and steps aside for full-screen apps unless you say otherwise. |
| **Mouse** (Razer Viper V3 Pro, Logitech PRO X Superlight 2, ATK A9 Plus, ASUS ROG Gladius III Wireless and AimPoint) | Built in, no Synapse, no G HUB, no ATK Hub, no Armoury Crate and no second program: RustKnob talks to the mouse over HID itself (the Superlight 2 through HID++, the A9 Plus through ATK's protocol, the Gladius III through Armoury Crate's; the Superlight 2 and the Gladius III not yet tried on a real one). When a device connects, its picture comes up large in the middle, then moves to the left and the rest comes in. With "Battery icons in the tray" on, every connected device gets its own icon in the notification area showing its percent (green while charging, yellow when low, red when critical); hover it for the name, click it for the device's card. When it wakes, a card says hello with its picture and battery. Switch DPI and the number rolls while a marker slides to the new stage. Below 25 % a yellow warning shows once; at 5 % a red one stays until you charge it (it fades when the pointer comes near). Another device plugged in at the same time gets its battery in a row under every mouse card. Pictures are fetched from this repository the first time a mouse shows up (they are not in the exe). Reads only, a few milliseconds every 400 ms while the mouse is awake, nothing while it sleeps or is not there. |
| **Every wireless device's battery** | One strip on the taskbar, just left of the notification area: an icon and a percent per device (a bolt while charging, a check when full, red below 15 %). "Battery on the taskbar" switches it; tray icons stay available. Over 800 mice, keyboards, headsets and controllers in 74 families ([list](devices/SUPPORTED.md)), plus any Bluetooth device Windows shows a battery for and any HID device with the standard battery usage. The protocols are not in the exe: only the file for a plugged-in device is fetched, once. One small read every 10 s while a device is awake, no CPU in between. |
| **Uploads** | Drag a file toward the top of the screen and drop it on the capsule. It uploads to fuckingfast.net with progress and speed, and the link is copied. `Ctrl+Alt+H` opens the history. |
| **Screenshots** | `Win+Shift+S` freezes and dims the screen. Drag a rectangle: it is copied, shrinks into the island, and `Ctrl+V` later tells you where it was pasted. Or click the round badge at a window's top right corner to take that window alone, even with other windows over it. Hold `Ctrl` to see the windows' parts (a list, a picture, a panel) faintly outlined: `Ctrl`+click takes one. `Esc` or right click cancels. |
| **Notifications** | Listens to a [ntfy](https://ntfy.sh) topic and shows messages with their own sound and volume. Device changes show the device name. |
| **Discord** | Mute or deafen yourself in Discord and a card with Discord's icon says so. No bot, no plugin, nothing installed in Discord: RustKnob reads the two switches of Discord's user panel through Windows' UI Automation (what screen readers use), asking only them every 300 ms once found. Works with the stable, PTB and Canary builds; a switch in settings turns it off. |
| **Settings** | `Ctrl+Alt+Shift+K` or the tray icon. English / Türkçe, dark / light / auto, a 30 FPS low-power mode, and a switch for every feature. |

### Shortcuts

| Keys / action | Result |
|---|---|
| Double middle click · `Ctrl+Alt+K` | Volume capsule (the hotkey closes it again) |
| Wheel with the capsule open | Volume; the capsule becomes the knob |
| Left / right click on it | Play-pause / next |
| Mouse back / forward near it | Previous / next song |
| `Ctrl+Alt+H` | Link history |
| `Ctrl+Alt+Shift+K` | Settings |
| `Win+Shift+S` | Screenshot (or run `RustKnob.exe --snip` from any shortcut) |

<br>

## Light on purpose

- **Idle is idle.** A few MB of memory, no timers, no polling. It only listens to the mouse and keyboard hooks.
- **Smooth.** Animations follow your display's vertical blank (up to 100 FPS), and only the part of the capsule that changed is redrawn.
- **Pay for what you use.** Cover decoding and audio capture exist only while *Pin media* is on and music is playing.
- **Polite.** Low priority, efficiency mode when nothing is on screen, no focus stealing. It never competes with a game.

## Privacy

RustKnob talks to the network only for what you ask: uploads (fuckingfast.net), the ntfy topic you set, the update check (GitHub), and, with *Synced lyrics* on, the song's title and artist sent to the lyrics services (LiriQo, LRCLIB). Settings live in `rustknob.ini` (next to the exe, or in `%APPDATA%\RustKnob`), the link history in `%LOCALAPPDATA%\RustKnob`. Nothing else leaves your PC.

## Build

```
cargo build --release
```

Needs Rust and the Visual Studio C++ build tools. `package.ps1` writes `dist/RustKnob.exe` and a zip. The pictures above are drawn by the real renderer: `cargo run --release --features demo -- --demo docs/img`.

## License

[MIT](LICENSE).

## Uninstall

*Apps & features* → RustKnob, or tray icon → *Uninstall*. Your settings file is kept.

---

# Türkçe

**RustKnob**, Windows için Dynamic Island tarzı bir kapsül: ses çubuğu, yuvarlak ses düğmesi, çalan şarkı, yükleme, ekran görüntüsü, bildirim ve ayarlar arasında şekil değiştirir. Odak çalmaz, borderless oyunların üstünde çalışır, boştayken neredeyse hiç CPU kullanmaz. Tek bir ~0,6 MB Rust exe.

**Kurulum:** [Son sürümden](https://github.com/thatsdai00/RustKnob/releases/latest) `RustKnob.exe` indir, çift tıkla, kurulum kapsülünde seçimlerini yapıp **Kur**'a bas. Yönetici izni gerekmez. SmartScreen uyarırsa *Ek bilgi → Yine de çalıştır* (exe imzalı değil).

**Güncelleme:** Yeni sürüm çıkınca indirilir, GitHub'ın yazdığı SHA-256 ile doğrulanır, ekranda bir şey yokken kurulur. Ayarların korunur; ayarlardan kapatılabilir.

| | |
|---|---|
| **Ses** | Orta tuşa çift tık (veya `Ctrl+Alt+K`), tekerlekle yuvarlak düğmeye dönüşür. |
| **Medya** | Yeni şarkıda başlık ve sanatçı; fare tuşlarıyla şarkı yönetimi. |
| **Medyayı sabitle** | Kapak, şarkı, sanatçı ve gerçek spektrum görselleştirici; renkler kapaktan gelir. Hoparlöre giden sesi dinler; varsayılan olarak ritme göre, bas vuruşlarında zıplar (Medya altındaki anahtar düz seviyelere döndürür). İsteğe bağlı senkron şarkı sözleri ([LiriQo](https://github.com/AlFarrizi-Studio/LiriQo), yedek olarak [LRCLIB](https://lrclib.net)) başlığın altında satır satır akar. Ayarlardaki ayrı **kelime kelime** anahtarı (*beta*), kelime zamanlaması olan şarkılarda her kelimeyi Apple Music gibi söylendikçe yakar. |
| **Fare** (Razer Viper V3 Pro, Logitech PRO X Superlight 2, ATK A9 Plus, ASUS ROG Gladius III Wireless ve AimPoint) | Synapse yok, G HUB yok, ATK Hub yok, Armoury Crate yok, ikinci program yok: RustKnob fareyle HID üzerinden kendisi konuşur (Superlight 2 HID++ ile, A9 Plus ATK protokolüyle, Gladius III Armoury Crate'in protokolüyle; Superlight 2 ve Gladius III henüz gerçek farede denenmedi). Bir cihaz bağlanınca önce görseli ortada büyük olarak gelir, sonra sola kayar ve diğer öğeler yüklenir. "Tepside pil ikonları" açıksa bağlı her cihaz bildirim alanında yüzdesini gösteren kendi ikonunu alır (şarjda yeşil, düşükken sarı, kritikte kırmızı); üzerine gelince adı görünür, tıklayınca cihazın kartı açılır. Fare uyanınca görseli ve piliyle bir kart çıkar. DPI değişince sayı yuvarlanır, işaret yeni kademeye kayar. %25'in altında bir kez sarı uyarı, %5'te şarja takana kadar kalan kırmızı uyarı. Aynı anda takılı başka bir cihazın pili de her fare kartının altında bir satırda görünür. Görseller fare ilk görüldüğünde bu depodan indirilir (exe'de değiller). Sadece okur; fare uyanıkken 400 ms'de bir birkaç milisaniye, uyurken ya da yokken hiç. |
| **Her kablosuz cihazın pili** | Görev çubuğunda, bildirim alanının hemen solunda tek bir şerit: her cihaz için ikon ve yüzde (şarjda şimşek, dolunca tik, %15 altında kırmızı). "Görev çubuğunda pil" ile açılıp kapanır; isteyen tepside ikonları da açabilir. 74 aileden 800'ü aşkın fare, klavye, kulaklık ve kumanda ([liste](devices/SUPPORTED.md)), artı Windows'un pilini gösterdiği her Bluetooth cihazı ve standart HID pil bilgisi veren her cihaz. Protokoller exe'de değil: yalnızca takılı cihazın dosyası bir kez indirilir. Uyanık cihaza 10 saniyede bir küçük bir okuma, arada hiç işlemci yok. |
| **Yükleme** | Dosyayı sürükleyip kapsüle bırak: fuckingfast.net'e yüklenir, link kopyalanır (`Ctrl+Alt+H` geçmiş). |
| **Ekran görüntüsü** | `Win+Shift+S`: seç, panoya kopyalansın, kapsüle uçsun; `Ctrl+V`'de nereye yapıştırıldığını söyler. Pencerenin sağ üstündeki yuvarlak rozete tıklarsan yalnızca o pencereyi alır, üstünde başka pencere olsa bile. `Ctrl` basılı tutunca pencerelerin parçaları (liste, görsel, panel) soluk çizgiyle belirir: `Ctrl`+tık birini alır. |
| **Bildirimler** | [ntfy](https://ntfy.sh) konusunu dinler. |
| **Discord** | Discord'da mikrofonu kapatınca ya da sağırlaştırınca Discord ikonuyla bir kart çıkar. Bot yok, eklenti yok, Discord'a bir şey kurulmaz: RustKnob Discord'un kullanıcı panelindeki iki düğmeyi Windows UI Automation ile okur (ekran okuyucuların kullandığı yol), bulduktan sonra 300 ms'de bir yalnızca onlara bakar. Ayarlardan kapatılabilir. |
| **Ayarlar** | `Ctrl+Alt+Shift+K` ya da tepsi simgesi. |

Derleme: `cargo build --release`.
