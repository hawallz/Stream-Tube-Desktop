# gpui-pre-apple 0.3.12, patched

Copy of [gpui-pre-apple 0.3.12](https://crates.io/crates/gpui-pre-apple)
(Zed's `gpui_macos` Metal renderer, Apache-2.0) with rounded corners for
surfaces, which the macOS GPU video path (`src/player/gl_macos.rs`) draws.

- `PaintSurface` (in gpui-pre) has no corner radii, so the app attaches them to
  the `CVPixelBuffer` it paints: a 32-byte CFData under the key
  `GPUISurfaceCornerRadii`, 8 native-endian f32 in scaled pixels:
  the rectangle to round (x, y, w, h) and the radii (top left, top right,
  bottom right, bottom left). `surface_rounding` in `metal_renderer.rs` reads
  it into two new `SurfaceBounds` fields, `round_bounds` and `corner_radii`.
- `surface_fragment` in `shaders.metal` gets the surfaces buffer and fades the
  pixels outside the rounded rectangle with the same signed distance field as
  quads. Only points inside `round_bounds` are affected, so a rectangle left
  over from an earlier paint never hides the rest of the picture. Without the
  attachment surfaces draw as before.

Every change is marked with "Stream Tube patch". Drop this folder and the
`[patch.crates-io]` entry in `Cargo.toml` once `surface()` supports corner radii
upstream.
