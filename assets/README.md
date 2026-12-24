# Kagari artwork

Edit [colors.json](source/colors.json) for the two palettes and
[paths.json](source/paths.json) for the vector outlines. The
[templates](source/templates/) position the artwork and share the bonfire
and lettering across layouts. The wordmark uses outlines and needs no font.

| Change | Source |
| --- | --- |
| Flame, logs and highlights | `mark` paths and the bonfire template |
| Letter shapes and spacing | `word` paths and the letters template |
| Source icon | `flame5B` and the `sourceTop` and `sourceBottom` stops |
| Package and application icons | `packageIcon`, `appTile` and their templates |
| Small favicon and document badge | `smallBadge` and their templates |

The 16 px source icon has a separate silhouette with a transparent K.
Use the light palette for white or unknown backgrounds and the dark palette
for dark backgrounds. The application tile has its own dark background.

From the repository root, run `node assets/source/build.cjs` to refresh the
SVGs with Node alone. To also refresh the VS Code extension PNG, run
`npm --prefix assets/source ci` and `npm --prefix assets/source run build`.
Review and commit the source and generated files together. Check both
backgrounds at 16 px before [packaging the editors](../editors/README.md#file-icons).
