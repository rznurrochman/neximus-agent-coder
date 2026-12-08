# Themes, fonts and prompt

Switch the app between Light, Dark and System, pick a terminal colour theme and size, choose the prompt of agent shells, and install a Nerd Font for your desktop terminal.

## Light, Dark or System

1. Open **Settings** in the rail.
   [Open Settings](action:nav.settings)
2. Under **Appearance**, click **Light**, **Dark** or **System**.
   *You should see:* the whole app change right away. The chosen button is highlighted.

**System** follows the light / dark setting of your desktop. Neximus reads it with
`gsettings get org.gnome.desktop.interface color-scheme` (GNOME, and desktops that set it too). When that setting
cannot be read, System shows the dark theme.

Faster: press `Ctrl+K` and pick **Theme: Light / Dark / System**. Each time it goes to the next one
(System → Light → Dark → System) and shows *Theme: Light*, *Theme: Dark* or *Theme: System*.

*If it fails:* System stays dark on a light desktop: your desktop does not set `color-scheme`. Pick **Light** directly.

## Terminal settings

The **Terminal** card of **Settings** sets every terminal of Neximus (agents, Konsole, tasks). Change what you want,
then click **Save**. **Cancel** puts back what is saved.

### Colour theme

1. Pick a theme in **Colour theme**:

| Theme | |
|---|---|
| **Auto (follow app)** | Neximus colours, light or dark with the app (default) |
| **Neximus**, **Neximus Light** | The app's own colours |
| **One Half Light**, **One Half Dark** | |
| **Dracula** | |
| **Catppuccin Mocha** | |
| **Tokyo Night** | |
| **Campbell (Windows)** | The colours of Windows Terminal |

   *You should see:* the **Preview** below change: the 16 colours, a powerline line and a sample command.
2. Click **Save**.
   *You should see:* *Settings saved. Prompt changes apply to agents started from now on.* The terminals change right away.

### Font and font size

- **Font size**: 11 to 20 px (default 14 px). It applies to every terminal right away after **Save**.
- **Font**: the terminals of the native app always draw with the built-in **JetBrains Mono** (a Nerd Font build, so
  powerline glyphs and icons work without installing anything). You can pick another font (CaskaydiaCove Nerd Font
  Mono, JetBrainsMono Nerd Font Mono, MesloLGS NF, Cascadia Mono, Fira Code, Hack, DejaVu Sans Mono, ..., or
  **Other (type a name)…**). It is saved and shown in the preview, and the Electron app uses it, but the native
  terminals keep JetBrains Mono for now. The note under the list says so.
- A font marked *(not on this device)* is not installed. Neximus checks with `fc-match`.

Symbols the built-in font lacks (for example some of Claude Code's) come from the system fonts *Noto Sans Symbols 2*,
*Noto Sans Symbols* or *DejaVu Sans*, when they are installed. See [Troubleshooting](action:help.open:tutorial:troubleshooting)
when you see empty boxes.

### Open terminal uses

**Open terminal uses (the Terminal button of an agent)** picks the desktop terminal program that opens in its own window:
System default (`xdg-terminal-exec`), Konsole, GNOME Terminal, GNOME Console, Ptyxis, Xfce Terminal, Tilix, kitty,
Alacritty, foot, WezTerm, Ghostty or XTerm. Only the installed ones are listed.

**Automatic** takes the program named in `$TERMINAL`, then your desktop's own (Konsole on KDE; GNOME Console, Ptyxis
or GNOME Terminal on GNOME; Xfce Terminal on Xfce), then the first one installed. The list shows which one that is,
for example *Automatic (Konsole)*.

*If it fails:* *Automatic (none found)* means no known terminal is installed ([Install a terminal](action:help.open:dep:terminal)).

## Prompt style

The prompt is what the shell of an agent shows before your cursor. It applies to agents started after you click
**Save** (stop and start an agent to see it).

| Style | What you get |
|---|---|
| **Neximus powerline (built in)** | Coloured segments in bash: agent, folder, git branch, exit code, then `❯` on the next line. Nothing to install. Your `~/.bashrc` still runs first |
| **Oh My Posh** | The prompt of [Oh My Posh](https://ohmyposh.dev), in bash. Greyed out when `oh-my-posh` is not found |
| **Plain (your own shell profile)** | Whatever your own `~/.bashrc` sets up |

Zsh and fish keep their own prompt with every style.

### Use Oh My Posh

1. Install Oh My Posh: [Install Oh My Posh](action:help.open:dep:oh-my-posh), or follow
   https://ohmyposh.dev/docs/installation/linux.
2. Start Neximus again, so it finds `oh-my-posh`.
3. In **Settings > Terminal**, pick **Oh My Posh**.
4. Optional: in **Oh My Posh theme (optional: theme file path or URL)**, type a theme, for example
   `~/themes/atomic.omp.json`. Empty uses Oh My Posh's default.
5. Click **Save**, then start an agent.
   *You should see:* the Oh My Posh prompt in the agent's terminal.
   *If it fails:* the option stays greyed out: `oh-my-posh` is not in the `PATH` Neximus was started with. If you
   installed it in `~/.local/bin`, make sure that folder is in your `PATH` in `~/.profile`, log out and in again.

## Nerd Fonts for your desktop terminal

Neximus' own terminals need no Nerd Font: the built-in font has the icons. Install one when you use Oh My Posh or
icons in your **desktop** terminal (the one the Terminal button opens), so that it shows the same symbols.

[Install a Nerd Font](action:help.open:dep:nerd-font)

**Arch, CachyOS, Manjaro:**

```bash
sudo pacman -S ttf-jetbrains-mono-nerd
```

**Debian, Ubuntu, Mint, Pop!_OS, Fedora, openSUSE** and others: download it from https://www.nerdfonts.com/font-downloads
(for example *JetBrainsMono*), then:

```bash
mkdir -p ~/.local/share/fonts/JetBrainsMonoNerd
unzip ~/Downloads/JetBrainsMono.zip -d ~/.local/share/fonts/JetBrainsMonoNerd
fc-cache -f
```

Check that it is installed:

```bash
fc-list | grep -i "JetBrainsMono Nerd"
```

Then pick *JetBrainsMono Nerd Font Mono* in your desktop terminal's own settings.
Use the **Mono** variant: the other ones draw icons two cells wide, over the next letter.

`unzip` is in the package `unzip` on every distribution above. `fc-cache` and `fc-list` come with fontconfig
([Install fontconfig](action:help.open:dep:fontconfig)).

## Related

- [Konsole](action:help.open:tutorial:konsole): terminal tabs without an agent.
- [Troubleshooting](action:help.open:tutorial:troubleshooting): text and font problems.
