#!/usr/bin/env python3
"""
Synap Logo — Parametric 2D Vector Generator (Single Source of Truth)
====================================================================
Generates mathematically exact, 120°-rotationally symmetric SVG marks
derived analytically from the isometric projection of the 3D Synap
interlocking L-prism assembly.

Shared 3D-to-2D geometric parameters (cube [-1, 1]^3):
  - arm_thickness (h): thickness of each L-block along its slab normal
  - arm_width     (w): in-plane width of each L-block arm
  - seam_gap      (g): uniform perpendicular breathing gap between modules
  - r_outer          : fillet radius on outer hexagon vertices
  - r_inner          : fillet radius on central context viewport vertices
  - r_seam           : fillet radius on seam corners (auto-clamped at 60° tip)

Zero external dependencies (Python 3.9+ standard library only).

Usage:
  python synap_logo_2d.py --all --outdir ./svg
  python synap_logo_2d.py --variant micro --seam-gap 0.13 --output synap-micro.svg
"""

from __future__ import annotations

import argparse
import math
from dataclasses import dataclass
from pathlib import Path
from typing import List, Sequence, Tuple

Vec2 = Tuple[float, float]
SQRT3 = math.sqrt(3.0)


@dataclass(frozen=True)
class LogoParams:
    """Core geometric parameters shared with the 3D CAD / Blender scripts."""
    arm_thickness: float = 0.68   # h in [-1, 1]^3 cube units (0.45 .. 0.85)
    arm_width: float = 0.68       # w in [-1, 1]^3 cube units (0.45 .. 0.85)
    seam_gap: float = 0.085       # uniform perpendicular gap in unit-hex space
    r_outer: float = 0.14         # outer hex corner fillet radius
    r_inner: float = 0.08         # central viewport corner fillet radius
    r_seam: float = 0.065         # seam bend & junction fillet radius
    r_tip: float = 0.045          # 60° outer seam-exit wedge fillet radius
    viewbox_size: float = 512.0   # SVG viewBox width & height
    padding_ratio: float = 0.08   # margin around outer hex circumradius

    def validate(self) -> None:
        if not (0.2 < self.arm_thickness < 0.95):
            raise ValueError("arm_thickness must be in (0.2, 0.95)")
        if not (0.2 < self.arm_width < 0.95):
            raise ValueError("arm_width must be in (0.2, 0.95)")
        if self.arm_thickness + self.arm_width >= 1.9:
            raise ValueError("arm_thickness + arm_width must leave a central aperture (< 1.9)")
        if self.seam_gap < 0.0:
            raise ValueError("seam_gap must be non-negative")


# Default studio-aligned color palettes (Order: [Bottom, Right, Top-Left])
PALETTES = {
    "color": ("#4B5C75", "#2563EB", "#0B1626"),      # Steel Slate / Synap Cobalt / Deep Midnight (light bg)
    "dark": ("#64748B", "#3B82F6", "#E2E8F0"),       # Slate / Bright Cobalt / Crisp Ice (dark bg)
    "two-color": ("#0B1626", "#2563EB", "#0B1626"),  # Strict 2-color flat (light bg)
    "two-color-dark": ("#E2E8F0", "#3B82F6", "#E2E8F0"),  # Strict 2-color flat (dark bg)
    "mono": ("currentColor", "currentColor", "currentColor"),
    "mono-black": ("#0B1626", "#0B1626", "#0B1626"),
    "mono-white": ("#FFFFFF", "#FFFFFF", "#FFFFFF"),
}

DEFAULT_OUTDIR = Path(__file__).resolve().parent.parent / "output"
ALL_PRESETS = (
    "color",
    "dark",
    "two-color",
    "two-color-dark",
    "mono",
    "mono-black",
    "mono-white",
    "mono-3d",
    "mono-black-3d",
    "mono-white-3d",
    "micro",
    "micro-color",
    "outline",
    "badge-light",
    "badge-dark",
    "app-icon-light",
    "app-icon-dark",
    "lockup-horizontal",
    "lockup-horizontal-dark",
    "lockup-vertical",
    "lockup-vertical-dark",
)


def iso_project(x: float, y: float, z: float) -> Vec2:
    """
    Orthographic isometric projection of [-1, 1]^3 viewed from (+1, +1, +1),
    normalized so the outer pointy-top hexagon has circumradius R = 1.0.
    """
    u = (y - x) * SQRT3 / 4.0
    v = (2.0 * z - x - y) / 4.0
    return (u, v)


def _sub(a: Vec2, b: Vec2) -> Vec2:
    return (a[0] - b[0], a[1] - b[1])


def _add(a: Vec2, b: Vec2) -> Vec2:
    return (a[0] + b[0], a[1] + b[1])


def _scale(v: Vec2, s: float) -> Vec2:
    return (v[0] * s, v[1] * s)


def _norm(v: Vec2) -> float:
    return math.hypot(v[0], v[1])


def _unit(v: Vec2) -> Vec2:
    n = _norm(v)
    if n < 1e-12:
        raise ValueError("Degenerate zero-length edge")
    return (v[0] / n, v[1] / n)


def _dot(a: Vec2, b: Vec2) -> float:
    return a[0] * b[0] + a[1] * b[1]


def _cross(a: Vec2, b: Vec2) -> float:
    return a[0] * b[1] - a[1] * b[0]


def _intersect_lines(p1: Vec2, d1: Vec2, p2: Vec2, d2: Vec2) -> Vec2:
    denom = _cross(d1, d2)
    if abs(denom) < 1e-12:
        raise ValueError("Parallel edges cannot be intersected")
    rhs = _sub(p2, p1)
    t = _cross(rhs, d2) / denom
    return _add(p1, _scale(d1, t))


def rotate_point(p: Vec2, deg: float) -> Vec2:
    rad = math.radians(deg)
    c, s = math.cos(rad), math.sin(rad)
    return (p[0] * c - p[1] * s, p[0] * s + p[1] * c)


def build_base_sector_vertices(params: LogoParams) -> Tuple[List[Vec2], List[float]]:
    """
    Build the exact 9-vertex CCW polygon of the bottom module (Block 1: z in [-1, -1+h])
    after analytical parallel offsetting of internal seam edges by seam_gap / 2.

    Returns:
      (vertices_in_math_coords, per_vertex_target_fillet_radii)
    """
    params.validate()
    h = params.arm_thickness
    w = params.arm_width
    half_gap = params.seam_gap / 2.0

    # Exact visible boundary of Block 1 in isometric projection (CCW order)
    raw: List[Vec2] = [
        iso_project(1.0, 1.0, -1.0),               # V0: Bottom outer hex vertex (120° convex)
        iso_project(-1.0 + h, 1.0, -1.0),          # V1: Bottom-right seam entry (120° convex)
        iso_project(-1.0 + h, 1.0, -1.0 + h),      # V2: Right seam bend (120° convex)
        iso_project(-1.0 + h, 1.0 - w, -1.0 + h),  # V3: Aperture right exit (120° convex)
        iso_project(1.0 - w, 1.0 - w, -1.0 + h),   # V4: Inner L-corner (120° concave)
        iso_project(1.0 - w, -1.0 + h, -1.0 + h),  # V5: Aperture left entry (120° convex)
        iso_project(1.0, -1.0 + h, -1.0 + h),      # V6: Left seam bend (120° concave)
        iso_project(1.0, -1.0, -1.0 + h),          # V7: Left outer seam tip (60° convex)
        iso_project(1.0, -1.0, -1.0),              # V8: Bottom-left outer hex vertex (120° convex)
    ]

    # Parallel inward shifts for each edge i -> (i + 1) % 9
    # Only internal seam edges (1, 2, 5, 6) are shifted inward by seam_gap / 2.
    edge_shifts = (
        0.0,       # E0: outer hex bottom-right
        half_gap,  # E1: right seam (vertical)
        half_gap,  # E2: right seam (150°)
        0.0,       # E3: central aperture
        0.0,       # E4: central aperture
        half_gap,  # E5: left seam (210°)
        half_gap,  # E6: left seam (150°)
        0.0,       # E7: outer hex left vertical
        0.0,       # E8: outer hex bottom-left
    )

    n = len(raw)
    shifted_lines: List[Tuple[Vec2, Vec2]] = []
    for i in range(n):
        p0 = raw[i]
        p1 = raw[(i + 1) % n]
        d = _unit(_sub(p1, p0))
        n_in = (-d[1], d[0])  # left normal points inward for CCW polygon
        shifted_lines.append((_add(p0, _scale(n_in, edge_shifts[i])), d))

    verts: List[Vec2] = []
    for i in range(n):
        p_prev, d_prev = shifted_lines[(i - 1) % n]
        p_curr, d_curr = shifted_lines[i]
        verts.append(_intersect_lines(p_prev, d_prev, p_curr, d_curr))

    radii = [
        params.r_outer,  # V0
        params.r_seam,   # V1
        params.r_seam,   # V2
        params.r_inner,  # V3
        params.r_inner,  # V4
        params.r_inner,  # V5
        params.r_seam,   # V6
        params.r_tip,    # V7 (60° tip)
        params.r_outer,  # V8
    ]
    return verts, radii


def build_faceted_sector_polygons(
    params: LogoParams,
    crease_gap: float = 0.068,
) -> Tuple[Tuple[List[Vec2], List[float]], Tuple[List[Vec2], List[float]]]:
    """
    Build the two-piece 3D-faceted monochrome polygons of Module 1:
      1. Outer side ribbon (wrapping the isometric outer hexagon perimeter)
      2. Inner top L-cap (facing the central context viewport)
    Separated analytically along the 3D ridge line (x=1 / y=1, z=-1+h) so
    the 3D interlocking depth reads crisply even in pure 1-bit monochrome.
    """
    params.validate()
    h = params.arm_thickness
    w = params.arm_width
    half_seam = params.seam_gap / 2.0
    half_crease = crease_gap / 2.0

    def offset_poly(raw: List[Vec2], shifts: Sequence[float]) -> List[Vec2]:
        n = len(raw)
        lines: List[Tuple[Vec2, Vec2]] = []
        for i in range(n):
            p0, p1 = raw[i], raw[(i + 1) % n]
            d = _unit(_sub(p1, p0))
            n_in = (-d[1], d[0])
            lines.append((_add(p0, _scale(n_in, shifts[i])), d))
        return [_intersect_lines(*lines[(i - 1) % n], *lines[i]) for i in range(n)]

    # 1. Outer side band (CCW)
    raw_outer = [
        iso_project(1.0, 1.0, -1.0),          # P0: bottom outer hex vertex
        iso_project(-1.0 + h, 1.0, -1.0),     # P1: bottom-right seam entry
        iso_project(-1.0 + h, 1.0, -1.0 + h), # P2: right ridge end
        iso_project(1.0, 1.0, -1.0 + h),      # P3: ridge center bend (concave)
        iso_project(1.0, -1.0, -1.0 + h),     # P4: left outer seam tip
        iso_project(1.0, -1.0, -1.0),         # P5: bottom-left outer hex vertex
    ]
    shifts_outer = (
        0.0,         # E0: outer bottom-right
        half_seam,   # E1: right seam
        half_crease, # E2: ridge right
        half_crease, # E3: ridge left + left seam
        0.0,         # E4: outer left vertical
        0.0,         # E5: outer bottom-left
    )
    radii_outer = [
        params.r_outer,  # P0
        params.r_seam,   # P1
        params.r_tip,    # P2
        params.r_inner,  # P3 (concave ridge elbow)
        params.r_tip,    # P4
        params.r_outer,  # P5
    ]

    # 2. Inner top L-cap (CCW)
    raw_inner = [
        iso_project(1.0, 1.0, -1.0 + h),           # Q0: ridge center corner
        iso_project(-1.0 + h, 1.0, -1.0 + h),      # Q1: right ridge end
        iso_project(-1.0 + h, 1.0 - w, -1.0 + h),  # Q2: aperture right exit
        iso_project(1.0 - w, 1.0 - w, -1.0 + h),   # Q3: inner L-elbow (concave)
        iso_project(1.0 - w, -1.0 + h, -1.0 + h),  # Q4: aperture left entry
        iso_project(1.0, -1.0 + h, -1.0 + h),      # Q5: left seam bend
    ]
    shifts_inner = (
        half_crease, # E0: ridge right
        half_seam,   # E1: right seam
        0.0,         # E2: aperture right
        0.0,         # E3: aperture left
        half_seam,   # E4: left seam
        half_crease, # E5: ridge left
    )
    radii_inner = [
        params.r_seam,   # Q0
        params.r_tip,    # Q1
        params.r_inner,  # Q2
        params.r_inner,  # Q3
        params.r_inner,  # Q4
        params.r_seam,   # Q5
    ]

    return (
        (offset_poly(raw_outer, shifts_outer), radii_outer),
        (offset_poly(raw_inner, shifts_inner), radii_inner),
    )


def polygon_to_rounded_svg_path(
    verts_svg: Sequence[Vec2],
    radii_svg: Sequence[float],
    precision: int = 3,
) -> str:
    """
    Convert a closed polygon in SVG (Y-down) coordinates into a clean path string
    with exact tangent circular-arc fillets (L / A commands).
    """
    n = len(verts_svg)
    u_prev: List[Vec2] = []
    u_next: List[Vec2] = []
    edge_len_next: List[float] = []
    tan_half: List[float] = []
    pullback: List[float] = []
    sweep_flags: List[int] = []

    for i in range(n):
        vp = verts_svg[(i - 1) % n]
        vc = verts_svg[i]
        vn = verts_svg[(i + 1) % n]

        e1 = _sub(vp, vc)
        e2 = _sub(vn, vc)
        l1 = _norm(e1)
        l2 = _norm(e2)
        d1 = (e1[0] / l1, e1[1] / l1)
        d2 = (e2[0] / l2, e2[1] / l2)

        cos_ang = max(-1.0, min(1.0, _dot(d1, d2)))
        half_ang = 0.5 * math.acos(cos_ang)
        t_half = math.tan(half_ang)

        # Turn direction walking vp -> vc -> vn in SVG Y-down coordinates
        e_in = (-d1[0], -d1[1])
        cross_turn = _cross(e_in, d2)
        sweep = 1 if cross_turn > 0 else 0

        r = max(0.0, radii_svg[i])
        d_req = r / t_half if t_half > 1e-6 else 0.0

        u_prev.append(d1)
        u_next.append(d2)
        edge_len_next.append(l2)
        tan_half.append(t_half)
        pullback.append(d_req)
        sweep_flags.append(sweep)

    # Edge-wise simultaneous clamping so adjacent fillets never overlap
    clamped = list(pullback)
    for i in range(n):
        j = (i + 1) % n
        edge_len = edge_len_next[i]
        total = clamped[i] + clamped[j]
        limit = 0.96 * edge_len
        if total > limit and total > 1e-9:
            ratio = limit / total
            clamped[i] *= ratio
            clamped[j] *= ratio

    def fmt(val: float) -> str:
        s = f"{val:.{precision}f}".rstrip("0").rstrip(".")
        return "0" if s == "-0" else s

    cmds: List[str] = []
    for i in range(n):
        vc = verts_svg[i]
        d = clamped[i]
        t1 = _add(vc, _scale(u_prev[i], d))
        t2 = _add(vc, _scale(u_next[i], d))
        r_eff = d * tan_half[i]

        if i == 0:
            cmds.append(f"M {fmt(t1[0])} {fmt(t1[1])}")
        else:
            cmds.append(f"L {fmt(t1[0])} {fmt(t1[1])}")

        if r_eff > 1e-4:
            r_str = fmt(r_eff)
            cmds.append(f"A {r_str} {r_str} 0 0 {sweep_flags[i]} {fmt(t2[0])} {fmt(t2[1])}")

    cmds.append("Z")
    return " ".join(cmds)


def _render_mark_paths(
    params: LogoParams,
    colors: Tuple[str, str, str],
    stroke_only: bool = False,
    stroke_width: float = 12.0,
    faceted: bool = False,
) -> List[str]:
    """Generate the rotated SVG <path> elements for the Synap mark (flat or 3D-faceted)."""
    size = params.viewbox_size
    cx = cy = size / 2.0
    scale = (size / 2.0) * (1.0 - 2.0 * params.padding_ratio)

    angles = (0.0, 120.0, 240.0)
    names = ("module-bottom", "module-right", "module-top-left")

    if faceted:
        (outer_v, outer_r), (inner_v, inner_r) = build_faceted_sector_polygons(params)
        sub_polys = (("outer", outer_v, outer_r), ("inner", inner_v, inner_r))
    else:
        base_verts, base_radii = build_base_sector_vertices(params)
        sub_polys = (("", base_verts, base_radii),)

    paths_xml: List[str] = []
    for ang, color, name in zip(angles, colors, names):
        for suffix, verts, radii in sub_polys:
            rot_verts = [rotate_point(v, ang) for v in verts]
            svg_verts = [(cx + v[0] * scale, cy - v[1] * scale) for v in rot_verts]
            svg_radii = [r * scale for r in radii]
            d_attr = polygon_to_rounded_svg_path(svg_verts, svg_radii)
            pid = f"{name}-{suffix}" if suffix else name
            if stroke_only:
                paths_xml.append(
                    f'    <path id="{pid}" d="{d_attr}" fill="none" stroke="{color}" '
                    f'stroke-width="{stroke_width:g}" stroke-linejoin="round" stroke-linecap="round"/>'
                )
            else:
                paths_xml.append(f'    <path id="{pid}" d="{d_attr}" fill="{color}"/>')
    return paths_xml


def generate_svg(
    params: LogoParams,
    colors: Tuple[str, str, str] = PALETTES["color"],
    include_metadata: bool = True,
    stroke_only: bool = False,
    stroke_width: float = 14.0,
    faceted: bool = False,
) -> str:
    """Render the complete 3-module Synap SVG string."""
    size = params.viewbox_size
    paths_xml = _render_mark_paths(
        params, colors, stroke_only=stroke_only, stroke_width=stroke_width, faceted=faceted
    )

    meta = ""
    if include_metadata:
        meta = (
            f"  <!-- Synap Parametric Mark | h={params.arm_thickness}, w={params.arm_width}, "
            f"gap={params.seam_gap}, r_outer={params.r_outer}, r_inner={params.r_inner} -->\n"
        )

    size_int = int(size) if size.is_integer() else size
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size_int} {size_int}" '
        f'width="{size_int}" height="{size_int}" role="img" aria-label="Synap">\n'
        f"{meta}"
        f'  <g id="synap-mark">\n'
        + "\n".join(paths_xml)
        + "\n  </g>\n</svg>\n"
    )


def generate_framed_icon_svg(
    params: LogoParams,
    colors: Tuple[str, str, str],
    bg_top: str,
    bg_bottom: str,
    border_color: str,
    mark_scale: float = 0.72,
    faceted: bool = False,
) -> str:
    """Render a squircle/rounded-square App Icon or monochrome badge SVG."""
    size = int(params.viewbox_size)
    margin = int(round(size * 0.04))
    inner = size - 2 * margin
    radius = int(round(inner * 0.225))
    paths_xml = _render_mark_paths(params, colors, faceted=faceted)
    offset = size * (1.0 - mark_scale) / 2.0
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" '
        f'width="{size}" height="{size}" role="img" aria-label="Synap App Icon">\n'
        f'  <defs>\n'
        f'    <linearGradient id="plate-bg" x1="0%" y1="0%" x2="0%" y2="100%">\n'
        f'      <stop offset="0%" stop-color="{bg_top}"/>\n'
        f'      <stop offset="100%" stop-color="{bg_bottom}"/>\n'
        f'    </linearGradient>\n'
        f'  </defs>\n'
        f'  <rect x="{margin}" y="{margin}" width="{inner}" height="{inner}" '
        f'rx="{radius}" ry="{radius}" fill="url(#plate-bg)" stroke="{border_color}" stroke-width="2"/>\n'
        f'  <g id="synap-mark" transform="translate({offset:.2f} {offset:.2f}) scale({mark_scale:.4f})">\n'
        + "\n".join(paths_xml)
        + "\n  </g>\n</svg>\n"
    )


def generate_lockup_svg(
    params: LogoParams,
    colors: Tuple[str, str, str],
    text_color: str,
    subtitle_color: str,
    orientation: str = "horizontal",
) -> str:
    """Render horizontal or vertical Brand Lockup (Mark + Wordmark [+ Slogan])."""
    paths_xml = _render_mark_paths(params, colors)
    font_stack = "Inter, -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, Helvetica, Arial, sans-serif"

    if orientation == "horizontal":
        w, h = 1120, 320
        m_scale = 220.0 / params.viewbox_size
        mx, my = 48.0, 50.0
        return (
            f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" '
            f'width="{w}" height="{h}" role="img" aria-label="Synap">\n'
            f'  <g id="synap-mark" transform="translate({mx:.1f} {my:.1f}) scale({m_scale:.5f})">\n'
            + "\n".join(paths_xml)
            + "\n  </g>\n"
            f'  <text x="308" y="212" font-family="{font_stack}" font-size="168" '
            f'font-weight="700" letter-spacing="-5" fill="{text_color}">Synap</text>\n'
            f"</svg>\n"
        )

    w, h = 720, 840
    m_scale = 420.0 / params.viewbox_size
    mx, my = (w - 420.0) / 2.0, 64.0
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" '
        f'width="{w}" height="{h}" role="img" aria-label="Synap — Capture by type, recall by context.">\n'
        f'  <g id="synap-mark" transform="translate({mx:.1f} {my:.1f}) scale({m_scale:.5f})">\n'
        + "\n".join(paths_xml)
        + "\n  </g>\n"
        f'  <text x="{w // 2}" y="628" text-anchor="middle" font-family="{font_stack}" '
        f'font-size="126" font-weight="700" letter-spacing="-4" fill="{text_color}">Synap</text>\n'
        f'  <text x="{w // 2}" y="706" text-anchor="middle" font-family="{font_stack}" '
        f'font-size="30" font-weight="500" letter-spacing="-0.3" fill="{subtitle_color}">'
        f"Capture by type, recall by context.</text>\n"
        f"</svg>\n"
    )


def preset_params(name: str) -> Tuple[LogoParams, Tuple[str, str, str]]:
    if name in PALETTES:
        return LogoParams(), PALETTES[name]
    if name in ("micro", "micro-color"):
        # Optical compensation for 16x16 / 18x18 / 32x32 favicons & tray icons
        return (
            LogoParams(
                arm_thickness=0.66,
                arm_width=0.66,
                seam_gap=0.135,
                r_outer=0.16,
                r_inner=0.07,
                r_seam=0.055,
                r_tip=0.035,
                viewbox_size=64.0,
                padding_ratio=0.06,
            ),
            PALETTES["mono"] if name == "micro" else PALETTES["color"],
        )
    if name == "mono-3d":
        return LogoParams(), PALETTES["mono"]
    if name == "mono-black-3d":
        return LogoParams(), PALETTES["mono-black"]
    if name == "mono-white-3d":
        return LogoParams(), PALETTES["mono-white"]
    if name == "outline":
        return LogoParams(padding_ratio=0.10), PALETTES["mono"]
    if name == "badge-light":
        return LogoParams(), PALETTES["mono-black"]
    if name == "badge-dark":
        return LogoParams(), PALETTES["mono-white"]
    if name in ("app-icon-light", "lockup-horizontal", "lockup-vertical"):
        return LogoParams(), PALETTES["color"]
    if name in ("app-icon-dark", "lockup-horizontal-dark", "lockup-vertical-dark"):
        return LogoParams(), PALETTES["dark"]
    raise ValueError(f"Unknown preset: {name}")


def render_preset_svg(name: str, params: LogoParams, colors: Tuple[str, str, str]) -> str:
    if name in ("mono-3d", "mono-black-3d", "mono-white-3d"):
        return generate_svg(params, colors, faceted=True)
    if name == "outline":
        return generate_svg(params, colors, stroke_only=True, stroke_width=8.5, faceted=True)
    if name == "badge-light":
        return generate_framed_icon_svg(
            params, colors, "#FFFFFF", "#F1F5F9", "#E2E8F0", mark_scale=0.72, faceted=True
        )
    if name == "badge-dark":
        return generate_framed_icon_svg(
            params, colors, "#0B0F17", "#000000", "#1E293B", mark_scale=0.72, faceted=True
        )
    if name == "app-icon-light":
        return generate_framed_icon_svg(params, colors, "#FFFFFF", "#EDF2F8", "#DCE4F0", mark_scale=0.72)
    if name == "app-icon-dark":
        return generate_framed_icon_svg(params, colors, "#182234", "#0A101C", "#24344D", mark_scale=0.72)
    if name == "lockup-horizontal":
        return generate_lockup_svg(params, colors, "#0B1626", "#4B5C75", orientation="horizontal")
    if name == "lockup-horizontal-dark":
        return generate_lockup_svg(params, colors, "#F8FAFC", "#94A3B8", orientation="horizontal")
    if name == "lockup-vertical":
        return generate_lockup_svg(params, colors, "#0B1626", "#4B5C75", orientation="vertical")
    if name == "lockup-vertical-dark":
        return generate_lockup_svg(params, colors, "#F8FAFC", "#94A3B8", orientation="vertical")
    return generate_svg(params, colors)


def main() -> None:
    parser = argparse.ArgumentParser(description="Generate parametric Synap 2D SVG logos.")
    parser.add_argument("--all", action="store_true", help="Export all standard presets.")
    parser.add_argument("--variant", choices=list(ALL_PRESETS), default="color")
    parser.add_argument("--outdir", type=Path, default=DEFAULT_OUTDIR)
    parser.add_argument("--output", type=Path, default=None)
    parser.add_argument("--arm-thickness", type=float, default=None)
    parser.add_argument("--arm-width", type=float, default=None)
    parser.add_argument("--seam-gap", type=float, default=None)
    parser.add_argument("--r-outer", type=float, default=None)
    parser.add_argument("--r-inner", type=float, default=None)
    parser.add_argument("--r-seam", type=float, default=None)
    args = parser.parse_args()

    if args.all:
        args.outdir.mkdir(parents=True, exist_ok=True)
        for preset in ALL_PRESETS:
            params, colors = preset_params(preset)
            out_path = args.outdir / f"synap-{preset}.svg" if preset.startswith(("app-icon", "badge", "lockup")) else args.outdir / f"synap-mark-{preset}.svg"
            out_path.write_text(render_preset_svg(preset, params, colors), encoding="utf-8")
            print(f"Wrote {out_path}")
        return

    params, colors = preset_params(args.variant)
    params = LogoParams(
        arm_thickness=args.arm_thickness if args.arm_thickness is not None else params.arm_thickness,
        arm_width=args.arm_width if args.arm_width is not None else params.arm_width,
        seam_gap=args.seam_gap if args.seam_gap is not None else params.seam_gap,
        r_outer=args.r_outer if args.r_outer is not None else params.r_outer,
        r_inner=args.r_inner if args.r_inner is not None else params.r_inner,
        r_seam=args.r_seam if args.r_seam is not None else params.r_seam,
        r_tip=params.r_tip,
        viewbox_size=params.viewbox_size,
        padding_ratio=params.padding_ratio,
    )
    default_name = f"synap-{args.variant}.svg" if args.variant.startswith(("app-icon", "badge", "lockup")) else f"synap-mark-{args.variant}.svg"
    out_path = args.output or (args.outdir / default_name)
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(render_preset_svg(args.variant, params, colors), encoding="utf-8")
    print(f"Wrote {out_path}")


if __name__ == "__main__":
    main()
