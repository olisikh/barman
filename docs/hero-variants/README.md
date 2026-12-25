# Barman hero comparisons

The README currently uses [`../hero.png`](../hero.png), the **spaced vignette** version. These full-resolution PNGs are kept so the final look can be chosen without losing earlier work. Open a PNG directly to inspect the small widget icons at native resolution. No variant changes the running bar or plugins.

## Finalists

| Version | Treatment |
| --- | --- |
| [Spaced vignette](source-vignette-spaced.png) | Current README hero; source-derived widget pixels, extra 24 px before the green Spotify control group, dimmed/blurred/vignetted Spotify backdrop. |
| [Soft blue border](source-spaced-border-blue-soft.png) | Original crisp widget/text pixels, subtle blue light only on the outer bar edges. |
| [Vivid blue border](source-spaced-border-blue-vivid.png) | Original crisp widget/text pixels, brighter blue light only on the outer bar edges. |

### Spaced vignette (current)

[![Spaced vignette preview](source-vignette-spaced.png)](source-vignette-spaced.png)

### Soft blue border

[![Soft blue border preview](source-spaced-border-blue-soft.png)](source-spaced-border-blue-soft.png)

### Vivid blue border

[![Vivid blue border preview](source-spaced-border-blue-vivid.png)](source-spaced-border-blue-vivid.png)

## Earlier source-based versions

- [Soft widget bloom](source-spaced-blue-soft.png) and [vivid widget bloom](source-spaced-blue-vivid.png): earlier blue explorations; these add halos around widget glyphs and **do not meet the crisp-bar requirement**. Preserved at the user's request, not proposed as finalists.
- [Faithful source crop](source-faithful.png): untouched original bar, moderate blur/dimming, no vignette or added Spotify spacing.
- [Soft vignette](source-vignette-soft.png): original bar and softened, vignetted backdrop; before added Spotify spacing.
- [Deep vignette](source-vignette-deep.png): darker vignette exploration.
- [Initial soft-blur trial](source-trial-soft.png), [dim-blur trial](source-trial-dim.png), and [dark-blur trial](source-trial-dark.png): earlier backdrop explorations. The initial trials used image-overlay processing rather than the final byte-preserving bar composition.

## Earlier generated versions

- [First generated image](generated-original.png), [refined generated image](generated-refined.png), and [generated icon restoration](generated-icon-restored.png). These are archived for comparison, **not** faithful references for widget geometry: generation omitted or reconstructed small UI details.

The border-only finalists are built from the spaced vignette. Their entire text/icon band (rows 9–57) retains identical RGB pixels; only the outer edge rows are illuminated. The Spotify window stays dimmed and blurred as before and is unchanged below the edge light. All older versions, including the rejected widget-bloom explorations, remain in this folder. The blue border variants are proposals, not the current README image.
