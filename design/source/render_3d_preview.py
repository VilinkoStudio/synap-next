#!/usr/bin/env python3
"""
Synap Logo — Pure-Python Studio 3D Rasterizer (NumPy + Pillow)
==============================================================
Renders the FreeCAD-exported `synap-logo.obj` aligned to the v3.5
Curvilinear Spatial Nexus brand sheet:
  - Exact orthographic isometric camera (+1, +1, +1)
  - Vectorized Z-buffer with Phong smooth normals & 2x SSAA
  - Directional key-light shadow map for realistic interlocking contact shadows
  - Tuned 3-plane studio lighting + ceramic gradient materials
  - Exports Standard 3D (transparent), macOS Light App Icon, and Dark Mode App Icon

Zero external 3D renderer dependencies (NumPy + Pillow only).

Usage:
  python3 design/source/render_3d_preview.py --all
  python3 design/source/render_3d_preview.py --res 1024 --ssaa 2
"""

from __future__ import annotations

import argparse
import math
from pathlib import Path
from typing import Dict, List, Tuple

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

DEFAULT_OUTDIR = Path(__file__).resolve().parent.parent / "output"

# Studio ceramic gradient materials aligned to v3.5 brand sheet:
# (hex_low, hex_high, roughness, coat_weight, grad_axis)
MATERIALS: Dict[str, Tuple[str, str, float, float, Tuple[float, float, float]]] = {
    # Bottom: Steel Slate on sides/lower -> Soft Ice Cyan on top-front
    "Synap_Module_Bottom": ("#3D5574", "#8CB8D8", 0.28, 0.22, (0.25, 0.25, 0.94)),
    # Right: Deep Indigo-Violet at bottom -> Vivid Cobalt-Azure at top
    "Synap_Module_Right": ("#5A32E6", "#2B86FF", 0.24, 0.28, (-0.15, 0.15, 0.98)),
    # Top-Left: Deep Midnight Navy on faces -> Muted Steel-Navy on upper bevels
    "Synap_Module_TopLeft": ("#081222", "#263954", 0.30, 0.22, (0.2, 0.2, 0.96)),
}


def hex_to_linear_rgb(hex_code: str) -> np.ndarray:
    h = hex_code.lstrip("#")
    srgb = np.array([int(h[i:i + 2], 16) / 255.0 for i in (0, 2, 4)], dtype=np.float32)
    return np.where(srgb > 0.04045, ((srgb + 0.055) / 1.055) ** 2.4, srgb / 12.92).astype(np.float32)


def load_obj_groups(obj_path: Path) -> Dict[str, Tuple[np.ndarray, np.ndarray, np.ndarray]]:
    """Parse multi-group Wavefront OBJ exported by synap_logo_3d_freecad.py."""
    verts: List[Tuple[float, float, float]] = []
    norms: List[Tuple[float, float, float]] = []
    group_faces: Dict[str, List[Tuple[int, int, int, int, int, int]]] = {}
    current = "default"

    with obj_path.open("r", encoding="utf-8") as f:
        for line in f:
            if line.startswith("o ") or line.startswith("g "):
                current = line.split()[1].strip()
                group_faces.setdefault(current, [])
            elif line.startswith("v "):
                parts = line.split()
                verts.append((float(parts[1]), float(parts[2]), float(parts[3])))
            elif line.startswith("vn "):
                parts = line.split()
                norms.append((float(parts[1]), float(parts[2]), float(parts[3])))
            elif line.startswith("f "):
                parts = line.split()[1:4]
                vi, ni = [], []
                for p in parts:
                    toks = p.split("/")
                    vi.append(int(toks[0]) - 1)
                    ni.append(int(toks[2]) - 1 if len(toks) > 2 and toks[2] else int(toks[0]) - 1)
                group_faces.setdefault(current, []).append((vi[0], vi[1], vi[2], ni[0], ni[1], ni[2]))

    v_arr = np.asarray(verts, dtype=np.float32)
    n_arr = np.asarray(norms, dtype=np.float32)
    result: Dict[str, Tuple[np.ndarray, np.ndarray, np.ndarray]] = {}
    for name, faces in group_faces.items():
        if not faces:
            continue
        f_arr = np.asarray(faces, dtype=np.int32)
        result[name] = (v_arr[f_arr[:, :3]], n_arr[f_arr[:, 3:]], f_arr)
    return result


def make_ortho_basis(forward_dir: np.ndarray) -> Tuple[np.ndarray, np.ndarray, np.ndarray]:
    """Build right-handed orthonormal basis (right, up, forward) looking toward origin."""
    fwd = forward_dir / np.linalg.norm(forward_dir)
    world_up = np.array([0.0, 0.0, 1.0], dtype=np.float32)
    if abs(float(np.dot(fwd, world_up))) > 0.99:
        world_up = np.array([0.0, 1.0, 0.0], dtype=np.float32)
    right = np.cross(world_up, fwd)
    right /= np.linalg.norm(right)
    up = np.cross(fwd, right)
    up /= np.linalg.norm(up)
    return right.astype(np.float32), up.astype(np.float32), fwd.astype(np.float32)


def rasterize_depth_only(
    groups: Dict[str, Tuple[np.ndarray, np.ndarray, np.ndarray]],
    half_size: float,
    light_dir: np.ndarray,
    size: int = 768,
    ortho_scale_factor: float = 3.6,
) -> Tuple[np.ndarray, Tuple[np.ndarray, np.ndarray, np.ndarray], float]:
    """Rasterize orthographic shadow map from key light direction."""
    lx, ly, lz = make_ortho_basis(light_dir)
    ortho_scale = ortho_scale_factor * half_size
    scale_px = size / ortho_scale
    cx = cy = size * 0.5
    zbuf = np.full((size, size), -1e9, dtype=np.float32)

    for name in MATERIALS:
        if name not in groups:
            continue
        tri_v = groups[name][0]
        px = cx + (tri_v @ lx) * scale_px
        py = cy - (tri_v @ ly) * scale_px
        pz = (tri_v @ lz) / half_size

        x0, x1, x2 = px[:, 0], px[:, 1], px[:, 2]
        y0, y1, y2 = py[:, 0], py[:, 1], py[:, 2]
        area = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0)
        valid = np.nonzero(np.abs(area) > 1e-6)[0]

        for idx in valid:
            ax, ay = float(x0[idx]), float(y0[idx])
            bx, by = float(x1[idx]), float(y1[idx])
            cx_v, cy_v = float(x2[idx]), float(y2[idx])

            min_x = max(0, int(math.floor(min(ax, bx, cx_v))))
            max_x = min(size - 1, int(math.ceil(max(ax, bx, cx_v))))
            min_y = max(0, int(math.floor(min(ay, by, cy_v))))
            max_y = min(size - 1, int(math.ceil(max(ay, by, cy_v))))
            if min_x > max_x or min_y > max_y:
                continue

            inv_area = 1.0 / float(area[idx])
            xs = np.arange(min_x, max_x + 1, dtype=np.float32) + 0.5
            ys = np.arange(min_y, max_y + 1, dtype=np.float32) + 0.5
            gx, gy = np.meshgrid(xs, ys)

            w0 = ((bx - gx) * (cy_v - gy) - (by - gy) * (cx_v - gx)) * inv_area
            w1 = ((cx_v - gx) * (ay - gy) - (cy_v - gy) * (ax - gx)) * inv_area
            w2 = 1.0 - w0 - w1

            inside = (w0 >= -1e-5) & (w1 >= -1e-5) & (w2 >= -1e-5)
            if not np.any(inside):
                continue

            z_interp = w0 * pz[idx, 0] + w1 * pz[idx, 1] + w2 * pz[idx, 2]
            sub_z = zbuf[min_y:max_y + 1, min_x:max_x + 1]
            mask = inside & (z_interp > sub_z)
            if np.any(mask):
                sub_z[mask] = z_interp[mask]

    return zbuf, (lx, ly, lz), ortho_scale_factor


def sample_soft_shadow(
    pbuf: np.ndarray,
    hit: np.ndarray,
    shadow_map: np.ndarray,
    light_basis: Tuple[np.ndarray, np.ndarray, np.ndarray],
    ortho_scale_factor: float,
    bias: float = 0.035,
) -> np.ndarray:
    """5x5 PCF soft shadow lookup in normalized [-1, 1]^3 world space."""
    lx, ly, lz = light_basis
    s_size = shadow_map.shape[0]
    scale = s_size / ortho_scale_factor
    cx = cy = s_size * 0.5

    u = cx + (pbuf @ lx) * scale
    v = cy - (pbuf @ ly) * scale
    z = pbuf @ lz

    lit = np.zeros(hit.shape, dtype=np.float32)
    offsets = (-2.0, -1.0, 0.0, 1.0, 2.0)
    count = 0
    for dy in offsets:
        for dx in offsets:
            iu = np.clip(np.rint(u + dx).astype(np.int32), 0, s_size - 1)
            iv = np.clip(np.rint(v + dy).astype(np.int32), 0, s_size - 1)
            sm_z = shadow_map[iv, iu]
            lit += (z + bias >= sm_z).astype(np.float32)
            count += 1
    lit /= float(count)
    return np.where(hit, lit, 1.0)


def rasterize_gbuffer(
    groups: Dict[str, Tuple[np.ndarray, np.ndarray, np.ndarray]],
    width: int,
    height: int,
    ortho_scale_factor: float = 3.85,
) -> Tuple[np.ndarray, np.ndarray, np.ndarray, np.ndarray, float]:
    """Rasterize all groups into orthographic isometric G-buffers."""
    cam_x = np.array([-1.0, 1.0, 0.0], dtype=np.float32) / math.sqrt(2.0)
    cam_y = np.array([-1.0, -1.0, 2.0], dtype=np.float32) / math.sqrt(6.0)
    cam_z = np.array([1.0, 1.0, 1.0], dtype=np.float32) / math.sqrt(3.0)

    all_v = np.concatenate([g[0].reshape(-1, 3) for g in groups.values()], axis=0)
    half_size = float(np.max(np.abs(all_v)))
    ortho_scale = ortho_scale_factor * half_size

    zbuf = np.full((height, width), -1e9, dtype=np.float32)
    nbuf = np.zeros((height, width, 3), dtype=np.float32)
    pbuf = np.zeros((height, width, 3), dtype=np.float32)
    mbuf = np.zeros((height, width), dtype=np.int16)

    scale_px = width / ortho_scale
    cx = width * 0.5
    cy = height * 0.5

    for mod_idx, name in enumerate(MATERIALS.keys(), start=1):
        if name not in groups:
            continue
        tri_v, tri_n, _ = groups[name]
        tri_v_norm = tri_v / half_size

        px = cx + (tri_v @ cam_x) * scale_px
        py = cy - (tri_v @ cam_y) * scale_px
        pz = (tri_v @ cam_z) / half_size

        x0, x1, x2 = px[:, 0], px[:, 1], px[:, 2]
        y0, y1, y2 = py[:, 0], py[:, 1], py[:, 2]
        area = (x1 - x0) * (y2 - y0) - (y1 - y0) * (x2 - x0)
        front = np.nonzero(area < -1e-6)[0]

        for idx in front:
            ax, ay = float(x0[idx]), float(y0[idx])
            bx, by = float(x1[idx]), float(y1[idx])
            cx_v, cy_v = float(x2[idx]), float(y2[idx])

            min_x = max(0, int(math.floor(min(ax, bx, cx_v))))
            max_x = min(width - 1, int(math.ceil(max(ax, bx, cx_v))))
            min_y = max(0, int(math.floor(min(ay, by, cy_v))))
            max_y = min(height - 1, int(math.ceil(max(ay, by, cy_v))))
            if min_x > max_x or min_y > max_y:
                continue

            inv_area = 1.0 / float(area[idx])
            xs = np.arange(min_x, max_x + 1, dtype=np.float32) + 0.5
            ys = np.arange(min_y, max_y + 1, dtype=np.float32) + 0.5
            gx, gy = np.meshgrid(xs, ys)

            w0 = ((bx - gx) * (cy_v - gy) - (by - gy) * (cx_v - gx)) * inv_area
            w1 = ((cx_v - gx) * (ay - gy) - (cy_v - gy) * (ax - gx)) * inv_area
            w2 = 1.0 - w0 - w1

            inside = (w0 >= -1e-5) & (w1 >= -1e-5) & (w2 >= -1e-5)
            if not np.any(inside):
                continue

            z_interp = w0 * pz[idx, 0] + w1 * pz[idx, 1] + w2 * pz[idx, 2]
            sub_z = zbuf[min_y:max_y + 1, min_x:max_x + 1]
            mask = inside & (z_interp > sub_z)
            if not np.any(mask):
                continue

            sub_z[mask] = z_interp[mask]
            mbuf[min_y:max_y + 1, min_x:max_x + 1][mask] = mod_idx

            w0m, w1m, w2m = w0[mask], w1[mask], w2[mask]
            n_tri = tri_n[idx]
            v_tri = tri_v_norm[idx]
            nbuf[min_y:max_y + 1, min_x:max_x + 1][mask] = (
                w0m[:, None] * n_tri[0] + w1m[:, None] * n_tri[1] + w2m[:, None] * n_tri[2]
            )
            pbuf[min_y:max_y + 1, min_x:max_x + 1][mask] = (
                w0m[:, None] * v_tri[0] + w1m[:, None] * v_tri[1] + w2m[:, None] * v_tri[2]
            )

    return zbuf, nbuf, pbuf, mbuf, half_size


def box_blur(img: np.ndarray, radius: int) -> np.ndarray:
    if radius <= 0:
        return img
    k = 2 * radius + 1
    p = np.pad(img, ((0, 0), (radius, radius)), mode="edge")
    cs = np.cumsum(np.pad(p, ((0, 0), (1, 0)), mode="constant"), axis=1)
    h_blur = (cs[:, k:] - cs[:, :-k]) / k

    p2 = np.pad(h_blur, ((radius, radius), (0, 0)), mode="edge")
    cs2 = np.cumsum(np.pad(p2, ((1, 0), (0, 0)), mode="constant"), axis=0)
    return (cs2[k:, :] - cs2[:-k, :]) / k


def shade_studio(
    zbuf: np.ndarray,
    nbuf: np.ndarray,
    pbuf: np.ndarray,
    mbuf: np.ndarray,
    shadow_factor: np.ndarray,
) -> np.ndarray:
    """Apply studio 3-plane lighting, contact shadows, ceramic gradients, and ACES tone map."""
    h, w = mbuf.shape
    hit = mbuf > 0

    n_len = np.linalg.norm(nbuf, axis=-1, keepdims=True)
    N = np.where(n_len > 1e-8, nbuf / np.maximum(n_len, 1e-8), 0.0)
    V = np.array([1.0, 1.0, 1.0], dtype=np.float32) / math.sqrt(3.0)

    # Strong cavity/seam AO using depth difference + module-boundary proximity
    z_clean = np.where(hit, zbuf, np.min(zbuf[hit]) - 0.8 if np.any(hit) else 0.0)
    z_blur_s = box_blur(z_clean, max(3, w // 90))
    z_blur_l = box_blur(z_clean, max(8, w // 32))
    occ = np.clip((z_blur_s - z_clean) * 2.8 + (z_blur_l - z_clean) * 1.1, 0.0, 0.78)
    ao = np.where(hit, 1.0 - occ * 0.78, 1.0)

    # Per-module ceramic gradient base color & roughness
    base_color = np.zeros((h, w, 3), dtype=np.float32)
    roughness = np.full((h, w), 0.28, dtype=np.float32)
    coat_w = np.full((h, w), 0.25, dtype=np.float32)

    for mod_idx, (_, (hex_a, hex_b, rough, coat, g_axis)) in enumerate(MATERIALS.items(), start=1):
        m = mbuf == mod_idx
        if not np.any(m):
            continue
        gd = np.array(g_axis, dtype=np.float32)
        gd /= np.linalg.norm(gd)
        proj = pbuf[m] @ gd
        p_min, p_max = float(np.percentile(proj, 5)), float(np.percentile(proj, 95))
        t = np.clip((proj - p_min) / max(p_max - p_min, 1e-4), 0.0, 1.0)[:, None]
        ca = hex_to_linear_rgb(hex_a)
        cb = hex_to_linear_rgb(hex_b)
        base_color[m] = ca * (1.0 - t) + cb * t
        roughness[m] = rough
        coat_w[m] = coat

    # Key light from upper-front-right to create crisp 3-plane tonal separation
    key_dir = np.array([2.2, 3.0, 6.8], dtype=np.float32)
    key_dir /= np.linalg.norm(key_dir)

    fill_dir = np.array([-3.0, 5.0, 2.2], dtype=np.float32)
    fill_dir /= np.linalg.norm(fill_dir)

    rim_dir = np.array([5.5, -2.5, 1.8], dtype=np.float32)
    rim_dir /= np.linalg.norm(rim_dir)

    # Subtle studio ambient (kept controlled so dark faces stay rich & deep)
    up_fac = np.clip(N[..., 2] * 0.5 + 0.5, 0.0, 1.0)[..., None]
    sky = np.array([0.24, 0.28, 0.36], dtype=np.float32)
    ground = np.array([0.07, 0.09, 0.14], dtype=np.float32)
    color = base_color * (ground * (1.0 - up_fac) + sky * up_fac) * ao[..., None]

    ndotv = np.clip(np.sum(N * V, axis=-1), 0.0, 1.0)
    fresnel = 0.04 + 0.96 * ((1.0 - ndotv) ** 5)

    lights = [
        (key_dir, np.array([1.00, 0.98, 0.96], dtype=np.float32), 1.55, shadow_factor),
        (fill_dir, np.array([0.82, 0.91, 1.00], dtype=np.float32), 0.42, np.ones_like(shadow_factor)),
        (rim_dir, np.array([0.76, 0.85, 1.00], dtype=np.float32), 0.34, np.ones_like(shadow_factor)),
    ]

    for L, l_col, l_int, shad in lights:
        ndotl = np.clip(np.sum(N * L, axis=-1), 0.0, 1.0)
        wrap_diff = np.clip((np.sum(N * L, axis=-1) + 0.06) / 1.06, 0.0, 1.0)

        H = L + V
        H /= np.linalg.norm(H)
        ndoth = np.clip(np.sum(N * H, axis=-1), 0.0, 1.0)

        shininess = np.clip(2.0 / (roughness ** 4) - 2.0, 10.0, 140.0)
        spec_base = (ndoth ** shininess) * (0.12 + 0.30 * fresnel) * (ndotl > 0)
        spec_coat = (ndoth ** 90.0) * coat_w * (0.22 + 0.78 * fresnel) * (ndotl > 0)

        vis = (0.28 + 0.72 * shad) * ao
        diff_term = base_color * wrap_diff[..., None] * vis[..., None]
        spec_term = (spec_base + spec_coat)[..., None] * (0.30 * base_color + 0.70) * (0.4 + 0.6 * shad)[..., None]
        color += (diff_term + spec_term) * (l_col * l_int)

    # Crisp edge rim light for ceramic bevel readability
    color += fresnel[..., None] * np.array([0.11, 0.14, 0.20], dtype=np.float32) * ao[..., None]

    # ACES Filmic tone mapping
    a, b, c, d, e = 2.51, 0.03, 2.43, 0.59, 0.14
    mapped = np.clip((color * (a * color + b)) / (color * (c * color + d) + e), 0.0, 1.0)

    # Linear -> sRGB
    srgb = np.where(mapped <= 0.0031308, mapped * 12.92, 1.055 * (mapped ** (1.0 / 2.4)) - 0.055)
    srgb = np.clip(srgb, 0.0, 1.0)

    rgba = np.zeros((h, w, 4), dtype=np.uint8)
    rgba[..., :3] = (srgb * 255.0 + 0.5).astype(np.uint8)
    rgba[..., 3] = np.where(hit, 255, 0).astype(np.uint8)
    return rgba


def compose_app_icon(mark_rgba: Image.Image, theme: str = "light") -> Image.Image:
    """Compose a macOS/iOS-style squircle App Icon with soft elevation shadow."""
    size = mark_rgba.width
    margin = int(size * 0.08)
    radius = int((size - 2 * margin) * 0.225)

    # Create smooth vertical gradient background plate
    yy = np.linspace(0.0, 1.0, size, dtype=np.float32)[:, None]
    if theme == "light":
        top_c = np.array([255, 255, 255], dtype=np.float32)
        bot_c = np.array([236, 241, 248], dtype=np.float32)
        shadow_alpha = 46
        mark_scale = 0.74
    else:
        top_c = np.array([24, 34, 52], dtype=np.float32)
        bot_c = np.array([10, 16, 28], dtype=np.float32)
        shadow_alpha = 90
        mark_scale = 0.74

    bg_rgb = np.broadcast_to(top_c * (1.0 - yy) + bot_c * yy, (size, size, 3)).astype(np.uint8)
    plate = Image.fromarray(bg_rgb, mode="RGB").convert("RGBA")

    # Rounded square mask
    mask = Image.new("L", (size, size), 0)
    draw = ImageDraw.Draw(mask)
    draw.rounded_rectangle([margin, margin, size - margin, size - margin], radius=radius, fill=255)
    plate.putalpha(mask)

    # Soft outer drop shadow under the icon tile
    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    tile_shadow = Image.new("RGBA", (size, size), (11, 22, 38, 0))
    ts_mask = mask.point(lambda p: int(p * (0.14 if theme == "light" else 0.28)))
    tile_shadow.putalpha(ts_mask)
    tile_shadow = tile_shadow.filter(ImageFilter.GaussianBlur(radius=size * 0.025))
    canvas.alpha_composite(tile_shadow, dest=(0, int(size * 0.015)))
    canvas.alpha_composite(plate)

    # Resize 3D mark and add subtle contact drop shadow inside tile
    ms = int(size * mark_scale)
    mark_resized = mark_rgba.resize((ms, ms), Image.Resampling.LANCZOS)
    offset = (size - ms) // 2

    mark_alpha = mark_resized.split()[3]
    mark_shadow = Image.new("RGBA", (ms, ms), (8, 16, 30, 0))
    mark_shadow.putalpha(mark_alpha.point(lambda p: int(p * (shadow_alpha / 255.0))))
    mark_shadow = mark_shadow.filter(ImageFilter.GaussianBlur(radius=size * 0.018))
    canvas.alpha_composite(mark_shadow, dest=(offset, offset + int(size * 0.018)))
    canvas.alpha_composite(mark_resized, dest=(offset, offset))
    return canvas


def main() -> None:
    parser = argparse.ArgumentParser(description="Render 3D studio preview of Synap logo from OBJ.")
    parser.add_argument("--obj", type=Path, default=DEFAULT_OUTDIR / "synap-logo.obj")
    parser.add_argument("--outdir", type=Path, default=DEFAULT_OUTDIR)
    parser.add_argument("--res", type=int, default=1024, help="Final output PNG resolution")
    parser.add_argument("--ssaa", type=int, default=2, help="Supersampling factor (1 or 2)")
    args = parser.parse_args()

    groups = load_obj_groups(args.obj)
    rw = args.res * args.ssaa
    zbuf, nbuf, pbuf, mbuf, half_size = rasterize_gbuffer(groups, rw, rw)

    key_dir = np.array([2.2, 3.0, 6.8], dtype=np.float32)
    shadow_map, light_basis, sm_scale = rasterize_depth_only(groups, half_size, key_dir, size=768)
    shadow_fac = sample_soft_shadow(pbuf, mbuf > 0, shadow_map, light_basis, sm_scale)

    rgba = shade_studio(zbuf, nbuf, pbuf, mbuf, shadow_fac)
    img = Image.fromarray(rgba, mode="RGBA")
    if args.ssaa > 1:
        img = img.resize((args.res, args.res), Image.Resampling.LANCZOS)

    args.outdir.mkdir(parents=True, exist_ok=True)
    out_std = args.outdir / "synap-icon-3d.png"
    out_macos = args.outdir / "synap-icon-3d-macos.png"
    out_dark = args.outdir / "synap-icon-3d-dark.png"

    img.save(out_std)
    compose_app_icon(img, theme="light").save(out_macos)
    compose_app_icon(img, theme="dark").save(out_dark)

    print(f"Wrote {out_std} ({args.res}x{args.res})")
    print(f"Wrote {out_macos} ({args.res}x{args.res})")
    print(f"Wrote {out_dark} ({args.res}x{args.res})")


if __name__ == "__main__":
    main()
