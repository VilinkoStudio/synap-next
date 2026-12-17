#!/usr/bin/env python3
"""
Synap Logo — Parametric 3D B-Rep CAD Builder (build123d / OpenCASCADE)
======================================================================
Builds the mathematically exact 3-module Synap assembly as true B-Rep solids
using `build123d` (Pythonic OpenCASCADE wrapper), including the 120°-symmetric
inner interlocking rabbet step (阶梯榫卯) on each L-module's long arm.

Exports to `design/output/` by default:
  - synap-logo.step  : Industry-standard B-Rep STEP (CNC / CAD / Fusion / SolidWorks)
  - synap-logo.stl   : Combined high-resolution watertight STL (3D printing)
  - synap-logo.obj   : Multi-group OBJ with smooth normals (for `render_3d_preview.py`)

Install dependency:
  pip install build123d
  # or run ephemerally with uv:
  uv run --with build123d python3 design/source/synap_logo_3d_build123d.py

CLI Usage:
  python3 design/source/synap_logo_3d_build123d.py
  python3 design/source/synap_logo_3d_build123d.py --scale-mm 25 --outdir design/output
"""

from __future__ import annotations

import argparse
import copy
import math
from pathlib import Path
from typing import List, Tuple

from build123d import (
    Axis,
    Box,
    BuildLine,
    BuildPart,
    BuildSketch,
    Compound,
    Line,
    Locations,
    Mode,
    Plane,
    Shape,
    ThreePointArc,
    Vector,
    export_step,
    export_stl,
    extrude,
    fillet,
    make_face,
)

# ============================================================================
# Shared Geometric Parameters (matches synap_logo_2d.py 1:1)
# ============================================================================
HALF_SIZE = 1.0          # Normalized bounding cube [-1, 1]^3
SCALE_MM = 25.0          # Physical CAD scale: 2 * 25mm = 50mm bounding cube
ARM_THICKNESS = 0.68     # h: slab thickness along module normal
ARM_WIDTH = 0.68         # w: in-plane arm width
GAP_3D = 0.045           # g: uniform 3D breathing seam clearance
R_BEND_OUTER = 0.28      # Outer L-corner fillet radius
R_BEND_INNER = 0.18      # Inner L-elbow fillet radius
R_END = 0.14             # Arm end corner fillet radius
R_EDGE_BEVEL = 0.095     # 3D rim fillet radius

# Interlocking Inner Step / Rabbet (榫卯阶梯) on the far end of each long arm
STEP_LEN = 0.86          # Length of stepped recess along long arm from -L
STEP_DEPTH = 0.24        # Depth stepped down from top face (-L + h)
STEP_RIM = 0.24          # Flush outer rim preserved along the outer face (+L)
R_STEP_FILLET = 0.055    # Fillet radius on the step terrace edges

# Tessellation quality for STL / OBJ export (in mm / radians)
LINEAR_DEFLECTION = 0.04
ANGULAR_DEFLECTION = 0.08  # radians (~4.6°)

DEFAULT_OUTDIR = Path(__file__).resolve().parent.parent / "output"


def _compute_rounded_l_arcs(scale: float) -> Tuple[List[Vector], List[Vector], List[Vector]]:
    """Compute exact tangent points (t1, t2) and midpoints for Module 1's 2D L-profile."""
    L = HALF_SIZE * scale
    h = ARM_THICKNESS * L
    w = ARM_WIDTH * L
    g = GAP_3D * L

    x_short_min = -L + h + g
    x_in = L - w
    y_in = L - w

    pts = [
        Vector(L, -L, 0.0),
        Vector(L, L, 0.0),
        Vector(x_short_min, L, 0.0),
        Vector(x_short_min, y_in, 0.0),
        Vector(x_in, y_in, 0.0),
        Vector(x_in, -L, 0.0),
    ]
    radii = [
        R_END * L,
        R_BEND_OUTER * L,
        R_END * L,
        R_END * L,
        R_BEND_INNER * L,
        R_END * L,
    ]

    n = len(pts)
    t1_list: List[Vector] = []
    t2_list: List[Vector] = []
    arc_mid_list: List[Vector] = []

    for i in range(n):
        vp = pts[(i - 1) % n]
        vc = pts[i]
        vn = pts[(i + 1) % n]

        e1 = vp - vc
        e2 = vn - vc
        l1, l2 = e1.length, e2.length
        d1 = e1.normalized()
        d2 = e2.normalized()

        cos_a = max(-1.0, min(1.0, d1.dot(d2)))
        half_a = 0.5 * math.acos(cos_a)
        th = math.tan(half_a)
        r = min(radii[i], 0.45 * min(l1, l2) * th)
        dist = r / th

        t1 = vc + d1 * dist
        t2 = vc + d2 * dist

        bis = (d1 + d2).normalized()
        center = vc + bis * (r / math.sin(half_a))
        arc_mid = center + (vc - center).normalized() * r

        t1_list.append(t1)
        t2_list.append(t2)
        arc_mid_list.append(arc_mid)

    return t1_list, arc_mid_list, t2_list


def build_base_module_solid(scale: float = SCALE_MM) -> Shape:
    """
    Build Module 1 as a true B-Rep solid on z in [-L, -L + h] with:
      1. Exact circular-arc rounded L-profile extrusion
      2. Recessed interlocking rabbet step (阶梯) on the inner-far end of the long arm
      3. Smooth B-Rep fillets on both the primary rim and the step terrace
    """
    L = HALF_SIZE * scale
    h = ARM_THICKNESS * L
    w = ARM_WIDTH * L
    t1_list, arc_mid_list, t2_list = _compute_rounded_l_arcs(scale)
    n = len(t1_list)

    with BuildPart() as part:
        with BuildSketch(Plane.XY.offset(-L)):
            with BuildLine():
                for i in range(n):
                    ThreePointArc(t1_list[i], arc_mid_list[i], t2_list[i])
                    p_start = t2_list[i]
                    p_end = t1_list[(i + 1) % n]
                    if (p_end - p_start).length > 1e-6:
                        Line(p_start, p_end)
            make_face()
        extrude(amount=h)

        # Apply primary rim fillets on top & bottom cap edges first
        z_bot = -L
        z_top = -L + h
        tol = 1e-4 * scale
        rim_edges = [
            e
            for e in part.edges()
            if (abs(e.bounding_box().min.Z - z_bot) < tol and abs(e.bounding_box().max.Z - z_bot) < tol)
            or (abs(e.bounding_box().min.Z - z_top) < tol and abs(e.bounding_box().max.Z - z_top) < tol)
        ]
        r_fillet = min(R_EDGE_BEVEL * L, 0.42 * h)
        fillet(rim_edges, radius=r_fillet)

        # Cut the inner interlocking rabbet step (榫卯阶梯) on the far end of the long arm:
        # Leaves the outer face (+x) flush by STEP_RIM while stepping the inner-top face down by STEP_DEPTH.
        step_x_min = L - w - 0.1 * L
        step_x_max = L - STEP_RIM * L
        step_y_min = -L - 0.1 * L
        step_y_max = -L + STEP_LEN * L
        step_z_min = z_top - STEP_DEPTH * L
        step_z_max = z_top + 0.1 * L

        bx = step_x_max - step_x_min
        by = step_y_max - step_y_min
        bz = step_z_max - step_z_min
        cx = 0.5 * (step_x_min + step_x_max)
        cy = 0.5 * (step_y_min + step_y_max)
        cz = 0.5 * (step_z_min + step_z_max)

        edges_before = set(part.edges())
        with Locations((cx, cy, cz)):
            Box(bx, by, bz, mode=Mode.SUBTRACT)

        # Gently round the newly created step terrace edges
        step_edges = [e for e in part.edges() if e not in edges_before]
        if step_edges:
            r_step = min(R_STEP_FILLET * L, 0.35 * STEP_DEPTH * L)
            try:
                fillet(step_edges, radius=r_step)
            except Exception:
                # Fallback: fillet only straight/planar edges of the terrace if corner merge is tight
                planar_step_edges = [
                    e
                    for e in step_edges
                    if abs(e.bounding_box().min.Z - step_z_min) < tol
                    and abs(e.bounding_box().max.Z - step_z_min) < tol
                ]
                if planar_step_edges:
                    fillet(planar_step_edges, radius=r_step * 0.7)

    return part.part


def write_multi_group_obj(
    modules: List[Tuple[str, Shape]],
    out_path: Path,
    scale_mm: float = SCALE_MM,
    linear_deflection: float = LINEAR_DEFLECTION,
    angular_deflection: float = ANGULAR_DEFLECTION,
) -> int:
    """
    Export all 3 B-Rep solids into a single Wavefront OBJ with named groups
    and smooth area-weighted vertex normals (consumed by `render_3d_preview.py`).
    """
    lines = [
        "# Synap Logo — Parametric 3D B-Rep Tessellation (build123d / OpenCASCADE)",
        f"# scale_mm={scale_mm}, h={ARM_THICKNESS}, w={ARM_WIDTH}, g={GAP_3D}, "
        f"step=({STEP_LEN},{STEP_DEPTH},{STEP_RIM})",
    ]
    v_offset = 1
    total_facets = 0

    for name, shape in modules:
        verts, tris = shape.tessellate(linear_deflection, angular_deflection)
        pts = [(v.X, v.Y, v.Z) for v in verts]
        total_facets += len(tris)

        # Compute smooth area-weighted vertex normals
        nx = [0.0] * len(pts)
        ny = [0.0] * len(pts)
        nz = [0.0] * len(pts)
        for i0, i1, i2 in tris:
            x0, y0, z0 = pts[i0]
            x1, y1, z1 = pts[i1]
            x2, y2, z2 = pts[i2]
            ax, ay, az = x1 - x0, y1 - y0, z1 - z0
            bx, by, bz = x2 - x0, y2 - y0, z2 - z0
            cx = ay * bz - az * by
            cy = az * bx - ax * bz
            cz = ax * by - ay * bx
            for idx in (i0, i1, i2):
                nx[idx] += cx
                ny[idx] += cy
                nz[idx] += cz

        lines.append(f"o {name}")
        lines.append(f"g {name}")
        for x, y, z in pts:
            lines.append(f"v {x:.6f} {y:.6f} {z:.6f}")
        for i in range(len(pts)):
            ln = math.sqrt(nx[i] * nx[i] + ny[i] * ny[i] + nz[i] * nz[i])
            if ln > 1e-12:
                lines.append(f"vn {nx[i]/ln:.6f} {ny[i]/ln:.6f} {nz[i]/ln:.6f}")
            else:
                lines.append("vn 0.000000 0.000000 1.000000")
        for i0, i1, i2 in tris:
            a, b, c = i0 + v_offset, i1 + v_offset, i2 + v_offset
            lines.append(f"f {a}//{a} {b}//{b} {c}//{c}")

        v_offset += len(pts)

    out_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return total_facets


def main() -> None:
    parser = argparse.ArgumentParser(description="Build Synap 3D B-Rep CAD files with build123d.")
    parser.add_argument("--scale-mm", type=float, default=SCALE_MM, help="Half bounding cube size in mm")
    parser.add_argument("--outdir", type=Path, default=DEFAULT_OUTDIR, help="Output directory")
    args = parser.parse_args()

    args.outdir.mkdir(parents=True, exist_ok=True)

    base_solid = build_base_module_solid(scale=args.scale_mm)
    axis = Axis((0.0, 0.0, 0.0), (1.0, 1.0, 1.0))

    specs = [
        ("Synap_Module_Bottom", 0.0),
        ("Synap_Module_Right", 120.0),
        ("Synap_Module_TopLeft", 240.0),
    ]

    named_shapes: List[Tuple[str, Shape]] = []
    labeled_children: List[Shape] = []
    for name, deg in specs:
        shape = base_solid.rotate(axis, deg) if deg != 0.0 else copy.copy(base_solid)
        shape.label = name
        named_shapes.append((name, shape))
        labeled_children.append(shape)

    assembly = Compound(label="SynapLogo", children=labeled_children)

    step_path = args.outdir / "synap-logo.step"
    stl_path = args.outdir / "synap-logo.stl"
    obj_path = args.outdir / "synap-logo.obj"

    export_step(assembly, str(step_path))
    export_stl(
        assembly,
        str(stl_path),
        tolerance=LINEAR_DEFLECTION,
        angular_tolerance=ANGULAR_DEFLECTION,
    )
    facets = write_multi_group_obj(named_shapes, obj_path, scale_mm=args.scale_mm)

    print(f"Wrote {step_path}")
    print(f"Wrote {stl_path}")
    print(f"Wrote {obj_path} ({facets} facets)")


if __name__ == "__main__":
    main()
