# Phone Mockup Assets

These are clean, straight-on, front-facing Samsung press-style renders embedded in the WIZard
binary. Geometry is never warped, skewed, or stretched: the only image edits are lossless PNG
re-encoding and proportional (uniform) downscaling where an image exceeded Rune's 1024 px image
atlas side limit. The phone screen cutout is overlaid with the live framebuffer or a clean
blank/powered-off framebuffer.

| File | Device | Original source | Author | License |
| :--- | :--- | :--- | :--- | :--- |
| `galaxy_s3.png` | Galaxy S III (`GT-I9300`) | [File:Samsung Galaxy S III.png](https://commons.wikimedia.org/wiki/File:Samsung_Galaxy_S_III.png) (870×1502 RGBA) | [GadgetsGuy](http://gadgetsguy.deviantart.com/art/Samsung-Galaxy-S3-by-gadguy-581649608) | [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/) |
| `galaxy_s4.png` | Galaxy S4 (`GT-I9500`) | [File:Samsung Galaxy S4.svg](https://commons.wikimedia.org/wiki/File:Samsung_Galaxy_S4.svg) (rasterized at 842×1644 RGBA) | Rafael Fernandez (`TheGoldenBox`) | [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/) |
| `galaxy_s5.png` | Galaxy S5 (`SM-G900F`) | [File:Samsung Galaxy S5.png](https://commons.wikimedia.org/wiki/File:Samsung_Galaxy_S5.png) (421×774) | GalaxyOptimus | [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/) |
| `galaxy_s7.png` | Galaxy S7 (`SM-G930F`) | [File:Samsung Galaxy S7.png](https://commons.wikimedia.org/wiki/File:Samsung_Galaxy_S7.png) (395×800) | GadgetsGuy and GalaxyOptimus | [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0/) |

## Modifications

- `galaxy_s3.png`: proportional downscale 870×1502 → 593×1024 (uniform scale 0.6818; aspect
  ratio preserved), re-encoded as RGBA PNG.
- `galaxy_s4.png`: Wikimedia raster of the SVG at 842×1644, proportional downscale → 524×1024
  (uniform scale 0.6223; aspect ratio preserved).
- `galaxy_s5.png`: original 421×774 dimensions; palette converted to RGBA PNG.
- `galaxy_s7.png`: original 395×800 dimensions, RGBA PNG.

Screen cutout rectangles and home-button hit rectangles are stored as integer coordinates in
`crates/wizard-app/src/mockups.rs` and scale uniformly with the image.

## Skipped devices (minimal fallback frame in the UI)

These presets currently use WIZard's clean minimal procedural fallback frame (no fabricated
brand art, logos, or fake UI; only a plain bezel and the framebuffer cutout):

- **Galaxy Y (`GT-S5360`)** — no clean straight-on render found. Wikimedia Commons only has a
  cutting-mat photo (`File:Samsung Galaxy Y (GT-S5360).png`, CC0); the Samsung press pack page
  is for the QWERTY Galaxy Y Pro, and other available front images are watermarked/white-box
  product shots.
- **Galaxy S3 Neo (`GT-I9301I`)** — no clean straight-on transparent/press render found;
  available images are angled lifestyle product photos.
- **Galaxy Core 2 (`SM-G355H`, cached ROM target)** — no clean straight-on render found;
  available images are angled photos or low-resolution thumbnails.

The previously considered `/tmp/mockups/galaxy_y.png` cutting-mat photo and the
`core2_*` / `s3neo_*` thumbnails were intentionally not used.
