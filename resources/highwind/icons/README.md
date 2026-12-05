# Highwind Rune icon

The `highwind-rune` binary shows this icon instead of Rex's: the window icon, the identity
mark, empty states (256 px) and desktop notifications (128 px). `rex-rune` keeps the Rex
icon in `resources/icons/`. The 32 px file is for a future `highwind-rune` launcher.

It is Highwind's logo (Rex with a dragon wing) in green. The source is
`assets/rune/icon-app.svg` in the Highwind repo (`design/logo/build.mjs`); `highwind-rune.svg`
here is a copy. The PNGs come from it with:

```sh
for s in 32 128 256; do rsvg-convert -w $s -h $s highwind-rune.svg -o highwind-rune-$s.png; done
```

The mark is built on Rex's logo, which belongs to Superlogical.
