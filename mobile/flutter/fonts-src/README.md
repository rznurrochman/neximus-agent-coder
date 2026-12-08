# Font sources (not bundled)

`assets/fonts/JetBrainsMono-{Regular,Bold}.ttf` are subsets of these files (0.5.3: 2.4 MB → 1.1 MB each), made with
fontTools (no hinting: phones' screens do not need it; all layout features kept):

    python3 -m fontTools.subset fonts-src/JetBrainsMono-Regular.ttf --no-hinting --layout-features='*' \
      --unicodes="U+0000-024F,U+0250-02FF,U+0300-036F,U+0370-03FF,U+0400-04FF,U+1E00-1EFF,U+2000-206F,U+20A0-20CF,U+2100-214F,U+2150-218F,U+2190-21FF,U+2200-22FF,U+2300-23FF,U+2400-243F,U+2460-24FF,U+2500-257F,U+2580-259F,U+25A0-25FF,U+2600-26FF,U+2700-27BF,U+27C0-27EF,U+27F0-27FF,U+2800-28FF,U+2900-297F,U+2B00-2BFF,U+E000-F8FF,U+FB00-FB06,U+FFFD" \
      --output-file=assets/fonts/JetBrainsMono-Regular.ttf

Kept: Latin, Greek, Cyrillic, punctuation, currency, arrows, maths, box drawing, blocks, shapes, symbols, dingbats,
braille (CLI spinners) and the private-use area (Powerline / Nerd Font icons). Another character falls back to the
system's font.
