# cosmic-oled-guard

[Английский](README.md) | Русский

Скринсейвер против выгорания OLED для **COSMIC**: если на конкретном мониторе
нет активности курсора/ввода заданное время, **только на этом мониторе**
включается полноэкранный слой, курсор на нём скрывается, а любая активность на
этом экране (движение курсора, клик, ввод в окне, которое на нём находится)
сразу поднимает его обратно.

Три режима (переключаются на лету в апплете):

* **Black screen** — чёрный слой: все пиксели OLED выключаются.
* **Pixel refresh** — процедурно генерируемая анимация (дрейфующий градиент
  оттенка, две бегущие полосы яркости и попиксельный шум), которая постоянно
  «прогоняет» все пиксели экрана через разные цвета и уровни яркости — тот же
  смысл, что у «восстанавливающих» видео, но без файлов и декодирования.
* **Calm gradient** *(новое в 0.3.0, ветка `beta`)* — мягкие пастельные
  «облака», плывущие по экрану: две бегущие диагональные волны (периоды 16 с и
  20 с), интерференционная картина которых заметно движется и меняется, поверх
  поля оттенка, поворачивающегося за 45 с. Без попиксельного шума, резких
  границ и мерцания: яркость держится в пределах 12–52 % и меняется меньше чем
  на 1 % (меньше одного шага 8-битного канала) за кадр. Каждый пиксель проходит
  собственные светлую и тёмную фазы и имеет одинаковую усреднённую за 80 с
  яркость, поэтому постоянных светлых или тёмных пятен (неравномерного износа)
  не возникает.

Настройки живут в cosmic-config и редактируются из **панельного апплета
COSMIC** (все настройки в одном поповере). Проверено на Fedora 44,
`cosmic-comp` / `cosmic-session` 1.11.0, два выхода (`eDP-1` — OLED ноутбука,
`HDMI-A-1`).

## Установка

### Пакеты RPM / DEB (рекомендуется)

```bash
packaging/package.sh          # собирает dist/cosmic-oled-guard-0.3.0-0.1.beta.2.fc44.x86_64.rpm и dist/cosmic-oled-guard_0.3.0~beta.2_amd64.deb
sudo dnf install ./dist/cosmic-oled-guard-0.3.0-0.1.beta.2.fc44.x86_64.rpm   # Fedora
sudo apt install ./dist/cosmic-oled-guard_0.3.0~beta.2_amd64.deb               # Debian/Ubuntu
sudo dnf remove cosmic-oled-guard                                   # удаление
sudo apt remove cosmic-oled-guard
```

Пакет ставит:

```
/usr/bin/cosmic-oled-guard              демон
/usr/bin/cosmic-oled-guard-applet       панельный апплет
/etc/xdg/autostart/cosmic-oled-guard.desktop   автозапуск для всех пользователей сеанса COSMIC
/usr/share/applications/io.github.cosmic_oled_guard.desktop   регистрация апплета
/usr/share/icons/hicolor/scalable/apps/io.github.cosmic_oled_guard{,-symbolic}.svg
/usr/share/{doc,licenses}/cosmic-oled-guard/…
```

DEB собран на Fedora 44, поэтому требует glibc не ниже той, что реально
нужна бинарникам (сейчас `libc6 (>= 2.43)` — определяется автоматически по
символам `GLIBC_*`). На старых Debian/Ubuntu пересоберите пакет на месте:
`packaging/package.sh deb`.

### Автозапуск

Ничего включать вручную не нужно. На Fedora `cosmic-session` собран без
встроенного autostart, но `cosmic-session.target` тянет
`xdg-desktop-autostart.target`, а `systemd-xdg-autostart-generator` превращает
`/etc/xdg/autostart/cosmic-oled-guard.desktop` (или `~/.config/autostart/…`)
в юнит `app-cosmic\x2doled\x2dguard@autostart.service`. Демон стартует при
входе в сеанс для каждого пользователя.

После первой установки юнит появится в текущем сеансе после перелогина или:

```bash
systemctl --user daemon-reload
systemctl --user start 'app-cosmic\x2doled\x2dguard@autostart.service'
systemctl --user status 'app-cosmic\x2doled\x2dguard@autostart.service'
journalctl --user -u 'app-cosmic\x2doled\x2dguard@autostart.service' -f
```

При удалении пакета/файла автозапуска достаточно `systemctl --user daemon-reload`.

### Апплет в панели

При первом запуске после установки пакета демон сам добавляет апплет в
**верхнюю панель**: в самое начало правой группы (рядом с системным треем,
перед индикатором раскладки). Настраивать вручную ничего не нужно.

Добавление делается один раз для пользователя (отмечается в ключе
cosmic-config `panel_applet_added`): если убрать апплет из панели, при
следующем входе он не вернётся. Обратно его всегда можно добавить через
COSMIC Settings → **Desktop → Panel → Configure panel applets → Add → OLED
Guard** и перетаскивать в списке как обычно. Если верхней панели нет, апплет
добавляется в панель с именем `Panel`.

Клик по иконке (монитор с полумесяцем) открывает все настройки.

Апплет в настройках COSMIC Settings объясняется тем, что у COSMIC нет API
расширений как в GNOME: штатная точка расширения — панельные апплеты
(отдельные Wayland-клиенты на Rust/libcosmic).

### Разработка: установка для текущего пользователя без root

```bash
./install.sh              # сборка + ~/.local/bin, ~/.local/share/{applications,icons}, ~/.config/autostart
./install.sh --uninstall  # убрать всё, кроме настроек
```

## Настройки (апплет)

| Параметр | Что делает |
|---|---|
| **Enable screensaver** | общий выключатель |
| **Idle timeout** | глобальный таймаут простоя: 1, 3, 5, 10, 15, 30 мин, 1 ч (по умолчанию **5 мин**) |
| **Fade in** | плавное появление: Off, 1, 2, 5 с (по умолчанию **2 с**) |
| **When a display is idle** | режим: **Black screen**, **Pixel refresh** или **Calm gradient** |
| **Displays** | для каждого найденного монитора (`eDP-1`, `HDMI-A-1`, …): `Default (…)`, конкретный таймаут или `Disabled` |

Всё применяется сразу, без перезапуска демона. Настройки хранятся в
cosmic-config: `~/.config/cosmic/io.github.cosmic_oled_guard/v1/<поле>` (RON,
по файлу на поле): `enabled`, `mode` (`Black` / `Refresh` / `Calm`), `timeout_secs`,
`fade_secs`, `outputs` (`{"eDP-1": (enabled: None, timeout_secs: Some(120))}`),
`panel_applet_added` (служебная отметка об однократном добавлении в панель).
Файл конфигурации создавать не нужно — отсутствующие поля берут значения по
умолчанию (enabled, black, 5 мин, fade 2 с).

Демон следит за каталогом cosmic-config и применяет изменения на лету; при
изменении настроек текущие оверлеи снимаются и отсчёт таймаутов начинается
заново. Список найденных мониторов демон публикует в
`$XDG_RUNTIME_DIR/cosmic-oled-guard/outputs.json` (обновляется каждые 10 с;
апплет считает его живым, если файл моложе 45 с, иначе показывает подсказку,
что демон не запущен).

### Флаги командной строки (для отладки, перекрывают настройки)

```
--timeout <DUR>   переопределить таймаут для всех выходов (300, 90s, 5m, 1h30m, 0 — выкл.)
--mode <MODE>     black | refresh | calm
--fade <DUR>      длительность появления (0 — мгновенно)
--dry-run         только писать в лог, оверлеи не создавать
-v                debug-логи
-h / -V           справка / версия
```

## Как это работает

| Что | Протокол |
|---|---|
| Полноэкранный слой поверх панели, без захвата клавиатуры | `zwlr_layer_shell_v1` (layer `overlay`, `exclusive_zone = -1`, `keyboard_interactivity = none`) + `wp_viewporter` |
| Black screen | `wp_single_pixel_buffer_manager_v1`: 1×1 чёрный буфер, растянутый на выход; альфа-фаза через `wl_surface.frame` |
| Pixel refresh | `wl_shm` (memfd, `XRGB8888`): два буфера 180p по аспекту выхода, кадр каждые ~33 мс (30 fps), `wl_buffer.release` для переиспользования буферов; таймер анимации останавливает себя, когда оверлеев нет |
| Calm gradient | те же два shm-буфера и таймер; две бегущие низкочастотные синусоидальные волны (периоды 16 с / 20 с) и поворот пастельного оттенка (45 с), без шума; яркость 12–52 %, изменение < 1/255 за кадр, одинаковая для всех пикселей усреднённая за 80 с яркость (нет постоянных светлых/тёмных зон) |
| На каком выходе курсор и двигается ли он | `ext-image-copy-capture`: cursor session на каждый `wl_output` (`enter` / `leave` / `position`); кадры не запрашиваются |
| Глобальная активность ввода (включая клавиатуру) | `ext-idle-notify-v1` v2: `get_input_idle_notification(0)` — игнорирует idle-inhibitors, что для защиты OLED и нужно |
| Какой выход в фокусе клавиатуры | `zcosmic_toplevel_info_v1` (v1): `state.activated` у toplevel → его `output_enter` / `output_leave` |
| Клик по оверлею | `wl_pointer.button` на нашем layer-surface + `wl_pointer.enter` (скрываем курсор через `set_cursor(None)`) |

Атрибуция активности:

* события `position` / `enter` курсорной сессии → активность на этом выходе;
* `ext-idle-notify` `resumed` без недавнего движения курсора → это клавиатура
  или клик → активность на фокусном(ых) выходе(ах), а если фокуса нет — на
  выходе с курсором;
* выход, у которого `last_activity` старше его таймаута, получает оверлей;
  любая активность на нём оверлей уничтожает.

### Hotplug

У `cosmic-comp` особенность: `output_enter` посылается только для тех
`wl_output`, которые клиент уже забиндил к моменту привязки
`zcosmic_toplevel_info_v1`, и только при первом объявлении toplevel (или смене
его выходов). Раньше из-за этого после подключения монитора клавиатурная
атрибуция для нового выхода ломалась до перезапуска демона. Теперь демон при
каждом появлении `wl_output` делает `stop()` на старом объекте
`zcosmic_toplevel_info_v1` и заново биндит v1 (композитор при этом заново
присылает все toplevel’ы с `output_enter` уже для нового `wl_output`).
Активность курсора на новом выходе работает сразу, список мониторов в апплете
обновляется на лету.

### Деградация на других композиторах

* нет `ext-image-copy-capture` → не знаем, где курсор: любая глобальная
  активность продлевает все экраны;
* нет `zcosmic_toplevel_info_v1` → ввод атрибутируется выходу с курсором;
* нет `ext-idle-notify` → клавиатура не отслеживается.

## Сборка и тесты

Нужен Rust ≥ 1.93 (edition 2024), Wayland-сессия COSMIC.

```bash
# только демон, без libcosmic (быстро):
cargo build --no-default-features --bin cosmic-oled-guard

# всё (демон + апплет; libcosmic тянется из git с submodule iced — первая сборка долгая):
cargo build --release

cargo test --no-default-features
cargo clippy --no-default-features --all-targets
cargo clippy --bin cosmic-oled-guard-applet
cargo fmt
```

Живая проверка:

```bash
# посмотреть, что происходит, ничего не затемняя:
./target/release/cosmic-oled-guard --dry-run --timeout 5s -v

# реальный оверлей через 3 с простоя, режим pixel refresh, без fade:
./target/release/cosmic-oled-guard --timeout 3s --mode refresh --fade 0s -v

# спокойный градиент вместо шумного pixel refresh:
./target/release/cosmic-oled-guard --timeout 3s --mode calm --fade 0s -v
# (любое движение курсора/клавиша снимает оверлей; Ctrl+C — выход)
```

## Ограничения и заметки

* **Не замена блокировки экрана** — только «погасить неиспользуемый экран».
  `cosmic-idle` продолжает работать независимо (DPMS-off через своё время).
* **Idle-inhibitors игнорируются** (специально): видео без ввода на экране без
  курсора/фокуса тоже уйдёт под оверлей. Для OLED это желаемое поведение.
* **Pixel refresh** — 30 fps, буфер 180 строк по аспекту выхода (растягивается
  viewporter’ом): около 3 % одного ядра на два экрана; таймер анимации
  работает только пока есть активный оверлей.
* **Flatpak-песочница** не подойдёт: `zwlr_layer_shell_v1`,
  `ext-image-copy-capture` и `zcosmic_toplevel_info_v1` отфильтрованы для
  sandbox-клиентов. Ставить нативно (пакетом или `install.sh`).
* **DEB** собран на Fedora 44 (glibc 2.43); на Debian/Ubuntu пересоберите
  `packaging/package.sh deb` в целевом окружении.
* Настройки из старой версии 0.1 (`~/.config/cosmic-oled-guard/config.toml`)
  не мигрируются — прочитайте значения и выставьте их в апплете.

## Структура

```
src/lib.rs, src/config.rs   общее: GuardConfig (cosmic-config), ScreenMode, парсеры, outputs.json
src/main.rs                 демон: добавление апплета в панель при первом запуске, Wayland-клиент, оверлеи, pixel-refresh, hotplug, наблюдение за конфигом
src/applet.rs               панельный апплет libcosmic: все настройки в поповере
resources/                  desktop-файлы (апплет, автозапуск) и SVG-иконки
packaging/package.sh        сборка release + RPM + DEB в dist/
packaging/cosmic-oled-guard.spec   spec для rpmbuild (пакует готовый staging)
install.sh                  сборка и установка/удаление для текущего пользователя
```
