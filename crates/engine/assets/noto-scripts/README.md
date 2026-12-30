# Noto script fallbacks

Unmodified regular faces from the [Noto fonts hinted TTF directory](https://github.com/notofonts/noto-fonts/tree/ffebf8c1ee449e544955a7e813c54f9b73848eac/hinted/ttf)
under the [SIL Open Font License 1.1](LICENSE). Each source directory has
the filename without the `-Regular.ttf` suffix. Verify with
`sha256sum -c SHA256SUMS` from this directory.

The engine loads each face on demand when a glyph is unavailable in the
selected and system fonts. Tibetan uses Noto Serif Tibetan.
