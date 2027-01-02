# Manual test plan — everything that changed since v0.6.2

**Baseline: v0.6.2 (2026-12-10).** This plan is rewritten each cycle to cover
what landed since the last tag, so it is deliberately near-empty right after a
release. Add a section as each user-facing feature merges, rather than trying
to reconstruct the cycle from the log at prep time. The 0.6.0 plan found three
defects that way, and all three were things a reader of the diff would not
have thought to look for.

`samples/README.md` has a per-file "does it look right" checklist for coverage
that shipped **at or before** 0.6.0. This plan does not repeat it beyond the
regression floor below.

---

## How to add to this plan

One section per feature, named for the issue. Under each, group checks by the
**file they need**, so a file is opened once and every check it can serve runs
together. For each check, say what to look at and what failure looks like.
"Renders correctly" is not a check anyone can fail honestly.

Before writing a check, **open the fixture and confirm it can show the thing**.
A constant field, a single-message file, or a domain that never reaches the
latitude in question will all pass a visual check while proving nothing.

Mark a check **priority** when it covers a path no automated test can judge:
something resampled, interpolated, or placed by a lookup rather than a formula.
Those are where the last cycle's defects were.

State explicitly where a check **cannot** be made by eye, and name the test that
covers it instead, rather than leaving a reader to attempt a judgment the data
cannot support.

A check marked **known** shows a gap that is already filed or reviewed and does
not block the release. Record what you see; a known check fails only if it
shows something other than what it describes.

---

## 0. Setup (once)

```sh
# From the repo root, at the commit being released (RELEASING.md's
# $RELEASE_SHA, the prep merge), not whatever master holds now. A pass that
# runs before the prep merge uses the tip of master instead.
git fetch origin && git checkout "$RELEASE_SHA"

# The napi CLI comes from the root package.json, so install it first.
npm ci --ignore-scripts

# Build the native module into the extension so the dev host runs current Rust,
# then compile the TypeScript.
( cd crates/fieldglass-napi && npx napi build --platform --release \
    --target x86_64-unknown-linux-gnu --output-dir "$(git rev-parse --show-toplevel)/extension/bin" )
( cd extension && npm ci && npm run compile )

# Full samples. If samples/ holds symlinks into another checkout
# (`find samples -maxdepth 1 -type l`), remove them first: the fetch writes
# through them. Remove a leftover samples/nam.grib2 too (NAM was retired on
# 2026-11-03; rrfs.grib2 replaced it).
tools/fetch_samples.sh

# Sanity: decode + reproject every sample headlessly before touching the UI.
node tools/preflight_samples.js

# Placement: read 200 seeded points per message or slice through the native
# module and through eccodes / xarray, and compare the cell, the value and the
# mask. The preflight only proves a file draws; this proves it draws in the
# right place. Needs the pre-commit venv's python3 (eccodes, xarray, netCDF4,
# h5netcdf, zarr, scipy). About a quarter of an hour, most of it the RTOFS grid. Exit 0
# is clean; a FAILURES block is a decode or placement bug until shown to be the
# oracle's. The MRMS -999 sentinel, eccodes' j-consecutive lookup, its alternate-row
# values and its answer past a reduced grid's last row are listed in the output
# as documented exceptions, not failures.
( ulimit -v 12000000; python3 -I tools/probe_parity_sweep.py samples )
```

The script fetches yesterday's 00Z run. NBM and ICON keep only a day or two of
data (MRMS and ECCC are short too), so a model can fail with a 403 or a 404.
The ECMWF step prints `no param '2t'` when it cannot fetch the index at all,
not only when the parameter is missing. Re-run just that model with today's
date or a later cycle, for example `DATE=$(date -u +%Y%m%d) tools/fetch_samples.sh nbm icon`
and `CYCLE=12 tools/fetch_samples.sh ecmwf`.

Then `F5` to launch the dev host, and in it File > Open Folder > `samples`.

To drive the dev host headless or on a virtual display, set
`files.simpleDialog.enable: true` and `window.dialogStyle: custom` in its
settings first. Without them the native Export dialogs never appear.

Paths below are relative to the repo root. `F:` marks a committed crate fixture
(always present); `S:` marks a `samples/` file (needs the fetch above); `B:`
marks a file the next step builds into `samples/0.6.0/`.

### 0.6.2 beside it

Several checks below compare with what 0.6.2 showed for the same file. Install
the released 0.6.2 from the Marketplace into a user-data and extensions folder
of its own, so it does not replace anything in your usual setup, and open the
same folder there. `--profile` will not do on its own: `--install-extension`
fails with "Profile not found" for a profile that has never been opened.

```sh
code --user-data-dir ~/.fg062-userdata --extensions-dir ~/.fg062-ext \
    --install-extension fieldglass.fieldglass@0.6.2
code --user-data-dir ~/.fg062-userdata --extensions-dir ~/.fg062-ext \
    --disable-workspace-trust samples
```

Keep `--disable-workspace-trust`. Without it the window opens in Restricted
Mode, and 0.6.2 declares no support for untrusted workspaces, so every file
opens in the text editor.

If the Marketplace is out of reach, build the `v0.6.2` tag in a worktree
outside this checkout the way the setup above builds this one, and launch its
dev host instead.

### The dry-run `.vsix`

The dev host runs everything in `extension/`, including files the package
leaves out, with an addon built on this machine. So the smoke test in
RELEASING.md §2, one file of each format, runs on what ships instead: the
linux-x64 `.vsix` from the release dry run, installed into a user-data and
extensions folder of its own, like 0.6.2 above. The sections below stay on
the dev host.

```sh
gh run download <run-id> -n vsix-linux-x64 -D ~/.fg-dry-vsix
code --user-data-dir ~/.fg-dry-userdata --extensions-dir ~/.fg-dry-ext \
    --install-extension ~/.fg-dry-vsix/fieldglass-linux-x64-X.Y.Z.vsix
code --user-data-dir ~/.fg-dry-userdata --extensions-dir ~/.fg-dry-ext \
    --disable-workspace-trust samples
```

Remove the three folders first if an earlier cycle left them. In that window,
the Extensions view lists Fieldglass at the version being released. Fail:
another version, or any file opening in the text editor.

### Build the files this cycle's checks need

Most committed GRIB files hold one message, and so does every file
`fetch_samples.sh` writes. That includes `cmc_wind_300_2010052400_p012.grib`,
which is wind *speed* at 300 hPa, not a u/v pair. Arrows, Compare on GRIB and
the reload checks all need two or more messages, and no committed NetCDF or Zarr
file has a real time or level axis to animate. This step builds those files
into `samples/0.6.0/`, which git ignores; the regression floor uses some of
them. It needs `curl`, and `xarray`, `zarr` 3 and `netCDF4` in the `python3`
you run it with. The pre-commit venv has them all. If yours lacks any, make a
throwaway environment for this step:
`python3 -m venv /tmp/fg-venv && /tmp/fg-venv/bin/pip install xarray 'zarr>=3' netCDF4`,
then run the Python steps below with `/tmp/fg-venv/bin/python` in place of
`python3`.

```sh
mkdir -p samples/0.6.0 && cd samples/0.6.0

# A real u/v pair at 10 m from GFS. NOMADS keeps a few days, so use
# yesterday's 00Z run.
D=$(date -u -d yesterday +%Y%m%d)
curl -fsSL -o gfs_wind.grib2 "https://nomads.ncep.noaa.gov/cgi-bin/filter_gfs_0p25.pl?dir=/gfs.${D}/00/atmos&file=gfs.t00z.pgrb2.0p25.f000&var_UGRD=on&var_VGRD=on&lev_10_m_above_ground=on"

# NCEP/NCAR reanalysis air temperature: 366 daily global fields for 2024.
# NetCDF-4, deflated, public domain.
curl -fsSL -o ncep_air_daily_2024.nc https://psl.noaa.gov/thredds/fileServer/Datasets/ncep.reanalysis/Dailies/surface/air.sig995.2024.nc

# The daily file again as Zarr, written by xarray: a consolidated v2 store
# and an unconsolidated v3 store.
python3 -c "
import xarray as xr
ds = xr.open_dataset('ncep_air_daily_2024.nc')
ds.to_zarr('air_v2.zarr', zarr_format=2, consolidated=True, mode='w')
ds.to_zarr('air_v3.zarr', zarr_format=3, consolidated=False, mode='w')
"

# A failed download can leave an HTML error page under the right name. This
# must print nothing.
for f in gfs_wind.grib2; do [ "$(head -c4 "$f")" = GRIB ] || echo "BAD $f"; done
python3 -c "
import netCDF4
assert netCDF4.Dataset('ncep_air_daily_2024.nc')['air'].shape[0] == 366
"
cd ../..

# Multi-message GRIB files made from committed fixtures, by rewriting a few
# octets. eccodes reads every one of them as the comments say.
python3 - <<'EOF'
from pathlib import Path

out = Path("samples/0.6.0")
g1 = Path("crates/fieldglass-grib1/tests/fixtures")
g2 = Path("crates/fieldglass-grib2/tests/fixtures")


def section(msg, number):
    at = 16
    while msg[at:at + 4] != b"7777":
        if msg[at + 4] == number:
            return at
        at += int.from_bytes(msg[at:at + 4], "big")
    raise SystemExit(f"no section {number}")


def patched(src, edits):
    b = bytearray(src)
    for at, value in edits:
        b[at] = value
    return bytes(b)


def write(name, *messages):
    (out / name).write_bytes(b"".join(messages))


# CMC's 300 hPa wind speed twice: a u/v "pair" at 45 degrees to the grid.
cmc = (g1 / "cmc_wind_300_2010052400_p012.grib").read_bytes()
write("cmc_pair.grib", cmc, cmc)

# HRRR temperature (stating grid-relative components, template 3.30 flags,
# bit 5) then a lat/lon field: two grids that cannot be compared.
hrrr = (g2 / "hrrr_complex_spd_lambert.grib2").read_bytes()
flags = section(hrrr, 3) + 14 + 32
grid_rel = patched(hrrr, [(flags, hrrr[flags] | 0x08)])
write("two_grids.grib2", grid_rel, (g2 / "regular_latlon_surface.grib2").read_bytes())

# A T383 spectral field twice, to Compare.
t383 = (g2 / "spectral_simple_t383.grib2").read_bytes()
write("spectral_pair.grib2", t383, t383)

# ECMWF 2 m temperature with the PDS rewritten: as committed; table 140
# id 229 (swh); DWD's own table 129; Meteo-France with ECMWF as sub-center;
# level type 250; level type 255.
t2m = (g1 / "j_consecutive_latlon.grib1").read_bytes()
p = 8
write(
    "grib1_names.grib1",
    t2m,
    patched(t2m, [(p + 3, 140), (p + 8, 229)]),
    patched(t2m, [(p + 4, 78), (p + 3, 129)]),
    patched(t2m, [(p + 4, 85), (p + 25, 98), (p + 3, 140), (p + 8, 229)]),
    patched(t2m, [(p + 9, 250)]),
    patched(t2m, [(p + 9, 255)]),
)

# A color table in a model Fieldglass refuses.
(out / "hsv.cpt").write_text("# COLOR_MODEL = HSV\n0 0-1-1 1 360-1-1\n")

# A continuous RGB table it imports: blue, white, red in two slices.
(out / "blue_white_red.cpt").write_text(
    "# COLOR_MODEL = RGB\n0 0/0/255 1 255/255/255\n1 255/255/255 2 255/0/0\n")
EOF

# Every file above decodes and renders headlessly, and lands in the right place.
# The preflight skips Zarr stores; the sweep covers them.
node tools/preflight_samples.js samples/0.6.0
( ulimit -v 12000000; python3 -I tools/probe_parity_sweep.py samples/0.6.0 )
```

`.h5` files do not open in Fieldglass by double-click: right-click the file,
*Open With…*, *Fieldglass Viewer*.

### Files by section

Each file is opened once; this is where its checks are.

| File | Sections |
|---|---|
| `S: samples/gfs.grib2`, `mirs_swath.nc`, `oisst.nc` | 1 |
| `S: samples/szip2_h5repack.h5`, `szip2_le_data.h5` | 1 |
| `B: samples/0.6.0/gfs_wind.grib2`, `ncep_air_daily_2024.nc`, `air_v3.zarr`, `air_v2.zarr` | 1 |
| `B: samples/0.6.0/two_grids.grib2`, `spectral_pair.grib2`, `cmc_pair.grib`, `grib1_names.grib1` | 1 |
| `B: samples/0.6.0/blue_white_red.cpt`, `hsv.cpt` | 1 |
| `F: crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2`, `spectral_simple_t63.grib2`, `bifourier_ellipse_ieee32.grib2` | 1 |
| `F: crates/fieldglass-netcdf/tests/fixtures/netcdf4_unsupported_type.nc` | 1 |
| `F: extension/src/test/fixtures/netcdf_classic_dummy.nc`, `healpix_n4_ring.grib2` | 1 |
| `F: crates/fieldglass/tests/fixtures/nbm_core_co_apcp.grib2` | 2 |
| `F: crates/fieldglass-grib1/tests/fixtures/hand_matrix_of_values.grib1` | 3 |
| `B: samples/0.6.0/gfs_wind.grib2`, `S: samples/mirs_swath.nc` | 1, 5 |
| `F: crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2` (copied to `samples/0.6.0/pick.grib2`) | 1, 5 |
| `F: crates/fieldglass-grib1/tests/fixtures/ecmwf_lfpw_msg0.grib1` | 6 |
| `F: crates/fieldglass-netcdf/tests/fixtures/cf_projected_mappings.nc` | 7 |
| `F: crates/fieldglass-grib2/tests/fixtures/southern_lambert.grib2` | 7 |
| `F: extension/src/test/fixtures/ersst_v5_187001_cdf1.nc`, `B: samples/0.6.0/calendars.nc` | 10 |
| `F: crates/fieldglass/tests/fixtures/uv_members.grib1`, `crates/fieldglass-grib1/tests/fixtures/spectral_simple_t63.grib1` | 11 |
| `F: crates/fieldglass-grib2/tests/fixtures/icon_d2_t_2m.grib2` | 12 |
| `F: crates/fieldglass-netcdf/tests/fixtures/hdf5_scale_offset_listing.h5` | 14 |
| `F: crates/fieldglass-zarr/tests/fixtures/zips/v3_nested.zarr.zip`, `stores/v3_nested`; any `.docx` | 16 |
| `F: crates/fieldglass-netcdf/tests/fixtures/hdf5_float16.h5` | 17 |
| `F: crates/fieldglass-geotiff/tests/fixtures/tiles_be_f16_deflate_pred3.tif`, `strips_le_f32.tif` | 17 |
| `B: samples/rtofs_ice.nc` | 16, 24 |
| `F: crates/fieldglass-netcdf/tests/fixtures/hdf5_chunk_past_ceiling.h5` | 24 |
| `F: crates/fieldglass-netcdf/tests/fixtures/h5py_string_attributes.h5`, `netcdf4_string_attributes.nc`, `h5py_many_empty_strings.h5` | 25 |
| `F: crates/fieldglass/tests/fixtures/palette_defaults.grib2`, `palette_wind_from_direction.nc` | 26 |
| `F: crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2`, `spectral_simple_t383.grib2`, `spectral_simple_t63.grib2`, `healpix_n4_ring.grib2`, `eta_lambert_msg0.grib2`; `S: samples/mirs_swath.nc` | 27 |
| `F: crates/fieldglass/tests/fixtures/gfs_0p25_rh_2mb.grib2` | 28 |
| `B: samples/0.6.0/gfs_t_wind.grib2`, `mixed_1048.grib2`, `wind_1048.nc`, `wind_1048.zarr` | 29 |
| `F: extension/src/test/fixtures/ersst_v5_187001_cdf1.nc`, `crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2`; `B: samples/0.6.0/ncep_air_daily_2024.nc` | 30 |
| `B: samples/0.6.0/ncep_air_daily_2024.nc`; `F: extension/src/test/fixtures/ersst_v5_187001_cdf1.nc`, `crates/fieldglass-netcdf/tests/fixtures/goes_geostationary.nc`, `crates/fieldglass-zarr/tests/fixtures/v3_crc32c_zstd`; `S: samples/gfs.grib2` | 32 |
| `F: crates/fieldglass-bufr/tests/fixtures/synop_compressed.bufr`, `ecmwf_tc_tracks.bufr`, `dwd_temp.bufr` | 39 |

---

## 1. Regression floor

Carried forward each cycle. This is the minimum for a release whose diff is
small, and it is *not* a substitute for the per-feature sections below it.

- [ ] `S: samples/gfs.grib2` — renders, reprojects, coastlines align.
- [ ] **Controls a grid can't use are hidden, and the panel says why**
      (#1036). On `gfs.grib2` with Projection on Source projection (next
      step), Resampling and the projection settings (Bounds, Center lon and
      lat, Hemisphere, Central meridian) are hidden: each appears only with a
      projection it acts on. Every other control shows, and there is no "Not
      available for this grid" line under the caption. On
      `S: samples/mirs_swath.nc`, Zonal average and Resampling are hidden;
      the line under the caption reads `Not available for this grid:
      Resampling, Zonal average`, starts closed, and opens (click, or Tab to
      it and press Enter) to `Resampling: this grid places each cell by
      its own coordinates, so the map always shows the nearest cell.` and
      `Zonal average: this grid's rows aren't circles of latitude.` Escape
      closes it with the focus on its line, and so does a click elsewhere
      (#2731). Nothing is grayed out.
- [ ] **Resampling shows only when the projection warps** (#1091). On
      `gfs.grib2` with Projection on Source projection there is no
      Resampling picker. Choose Equirectangular: it appears. Set it to
      Bilinear, switch to Source projection and back: it is still Bilinear and
      the map is the same as before. Do the same on a NetCDF slice
      (`B: samples/0.6.0/ncep_air_daily_2024.nc`, `air`).
      Nothing else in the toolbar leaves a blank gap or stays visible when it
      should be gone. The one exception is the empty row under Bounds while
      it is on Auto: that space is reserved on purpose, so the map does not
      move under the pointer when a wheel or drag switches Bounds to Manual
      (#1228). Field B's place in the Compare row while Compare is off is
      kept empty too, one control row at most, as the Bounds row's is
      (#1429, #1715): a slice's Field B steppers that take several lines
      when shown keep one line while hidden.
- [ ] **No Resampling on a grid of cell centers** (#1225). On
      `S: samples/mirs_swath.nc` (`TPW`), choose Equirectangular, then
      Mollweide: there is still no Resampling picker, the line still lists
      Resampling, and the caption ends `(nearest)`. Fail: a Resampling picker
      on either map. The warp draws such a grid nearest whatever is asked, so
      Bilinear would change nothing.
- [ ] **Contours on `gfs.grib2` in Mollweide.** No isoline streaks straight
      across the map. Use Mollweide rather than Equirectangular: an
      equirectangular raster is as wide as the grid, which lands the last pixel
      on the seam and hides the gap the bug lives in (#332).
- [ ] `F: crates/fieldglass-grib2/tests/fixtures/spectral_simple_t63.grib2` — a
      spectral field still synthesizes and renders.
- [ ] **A field with no rows and columns states its own size.** The spectral
      file above reads `T63`, `extension/src/test/fixtures/healpix_n4_ring.grib2`
      reads `Nside 4`, and
      `F: crates/fieldglass-grib2/tests/fixtures/bifourier_ellipse_ieee32.grib2`
      reads `N4 M4`. Bi-Fourier decodes only to coefficients and does not
      render, so check its Size column and the note in its row, which reads
      `Render not available: Bi-Fourier synthesis isn't supported, so these
      coefficients can't be drawn.` (#1465), not "grid dimensions unknown".
- [ ] **A coarse grid reprojects at display scale** (#514). The HEALPix file
      above in **Orthographic**: the globe's edge is a smooth circle, not a
      staircase, and the coastlines follow it rather than floating over blank
      pixels. The data stays blocky — 192 pixels is all there is — and the
      source view shows that honestly.
- [ ] `F: extension/src/test/fixtures/netcdf_classic_dummy.nc` — classic NetCDF
      metadata view renders.
- [ ] **A variable with no cells says why** (#1425). In the same file `time`
      is unlimited with no records. Click Render on `AGC_1202`: the status
      reads `nothing to draw: "time" (dimension 0 of "AGC_1202") has
      length 0`, with no `Error:` in front, no picture and no color bar.
      Export PNG is disabled, its tooltip `Nothing is drawn to export`, not
      a word about a failed render (#2309). The axis pickers and Compare stay; the empty frame, the Line
      plot box, Flip Y axis and the Colors, Color Range and Overlay rows are
      hidden (#1426). Fail: the panel stays on `Rendering…`, or calls it an
      error.
      Set Y axis to `z` (time across), then turn Compare on, then pick
      `CD_310`: each says the same of its own variable, and the panel keeps
      answering.
- [ ] Make an empty `.nc` file anywhere (`: > empty.nc`) and open it: the page says
      `Nothing to list in this file.`, not `No messages found.`, which is
      kept for GRIB (#1053).
- [ ] `F: crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2` —
      the canonical GRIB2 path renders.
- [ ] **Difference map, on NetCDF**: `S: samples/mirs_swath.nc` → `BT` at two
      different `Channel` indices, **Compare**. The difference renders and the
      probe reads the *combined* value, not field A (#329).
- [ ] **Difference map, on GRIB**: `B: samples/0.6.0/gfs_wind.grib2`, message 0
      (UGRD) **Compare** A − B against message 1 (VGRD). The difference renders,
      and the probe at one point reads u minus v there, not u.
- [ ] **A Compare click on a spectral field reads both values** (#815
      regression). The combined readout now comes from the library's own
      rule. `B: samples/0.6.0/spectral_pair.grib2` holds one T383 field
      twice, which the map draws at T359. Render message 0 and click a point:
      the readout reads `… shown · … at full detail (T383)`. Set Compare to
      `A + B` with Field B on message 1 and click the same point: both numbers
      are twice what they were, and the `(T383)` stays. Then Export CSV… with
      Compare off: the file's first line is `# spectral field shown at T359
      of T383: wavenumbers above T359 are not included`. Failure looks like
      a single value on the Compare map, or a CSV with no `#` line.
      `crates/fieldglass/conformance/probe_combined.json` holds the values.
- [ ] **Field B shows only while Compare is on** (#1715). On the GRIB
      difference map above, set Operation to `(off)`: the Field B picker
      is hidden, leaving its room empty, and nothing else in the toolbar
      or the map below it moves. Set A − B again: Field B is back, still on
      message 1, and the map is the difference again. Do the same on
      `B: samples/0.6.0/ncep_air_daily_2024.nc` (`air`) with Field B's
      `time` stepper moved to step 5: with Compare off its steppers are
      hidden, leaving their room empty, and with it on they read step 5
      again. Narrow the editor until Field B's steppers take two lines or
      more with Compare on, then set Operation to `(off)`: the room left
      is one line, not several (#1429); turning Compare on again grows it
      back to every stepper. On the GRIB map, untick Arrows: the V
      component and `every … cells` are hidden, leaving their room empty,
      while the arrows' color and weight stay; tick it and they are back
      with the V component chosen before. Fail: a Field B picker or
      stepper with Compare off, a V component with Arrows off, several
      blank lines where Field B was, the map or the toolbar's rows
      jumping as Compare is toggled in a wide panel or Arrows in any, or
      Field B back on another message or step.
      `compare-field-b.test.ts` drives all of this through the panel.
- [ ] **Zoom and drag-pan.** On `S: samples/gfs.grib2` with Projection on
      Equirectangular, scroll over the map to zoom in around the pointer, then
      drag it east across the date line. The image follows the drag at once
      and redraws sharp when you let go, the coastlines stay on the field, and
      the Bounds fields hold the new window. Reset view puts the whole globe
      back. A click without a drag still reads the value under the pointer.
      Failure looks like the image jumping back, a seam or blank band where
      the drag crossed 180°, or the Bounds fields not following.
- [ ] **Animate.** On `B: samples/0.6.0/ncep_air_daily_2024.nc`, `air`, the
      Animate row starts on `time`. Press play: the map, the label beside the
      buttons and the line under the heading step through the dates together,
      and the color bar's maximum and minimum stay at the first frame's
      values while it plays. Move the slice slider by hand:
      playback stops. Failure looks like a label one step behind the map, or
      every frame stretched to its own colors.
- [ ] **Import Color Table.** Run *Fieldglass: Import Color Table…* and pick
      `B: samples/0.6.0/blue_white_red.cpt`. The message reads `Fieldglass:
      imported color table "blue_white_red" (2 slices). Pick it under Imported
      in a render panel's Colormap menu.`, and the table is
      under Imported in the Colormap menu of every open render panel. Pick it:
      the map runs blue through white to red. Then import
      `B: samples/0.6.0/hsv.cpt`: the error reads `Fieldglass: could not import
      hsv.cpt: line 1: color model "HSV" is not supported; only RGB tables
      are`, and nothing new appears under Imported. Reload the window: the
      first table is still listed.
- [ ] **Export PNG** from one render; the file opens and matches what was on
      screen.
- [ ] Tick **Contours** and **only**, then **Export PNG**: the file shows the
      isolines without the color field, and no color bar. In the bar's place,
      a key reads `Contours every 10 K`
      above the field's range, such as `221.5 … 309.7 K` (the figures depend on
      the gfs.grib2 you fetched). In the PNG it is two lines; on screen it wraps
      only between words, so it can take three or four lines. It carries your field's interval, range and units. Type an
      interval and the key follows; blank is the automatic spacing (#1463).
      The key's range is the color range the lines are spaced over, not
      always the data's. Set Color Range to Manual with min and max inside
      your field's range (say 250 and 300 on gfs's 221 to 310 K field): the key
      reads `Contours every 5 K` above `250.0 … 300.0 K`: the lines respace over
      that range, every 5 K where they were every 10. Back to
      Auto, it reads the data's range again. Failure looks like a key that
      keeps the data's range under a manual one.
      `a_manual_range_spaces_the_automatic_contours` and
      `one_manual_end_takes_the_other_from_the_data` (both in
      `crates/fieldglass/tests/color_range_rules.rs`; the second also in
      `crates/fieldglass/src/color_range.rs`) pin the one range the
      lines and the colors share, and `composeContourKey` in
      `extension/src/test/suite/contour-key.test.ts` pins the key's text. No
      test drives the panel's respacing under a manual range, so that part
      is by eye.
      An interval too small for the range is refused, not drawn in part
      (#1484). Back on Auto, type `0.01` as the interval: no isolines are
      drawn, the key reads `No contours drawn`, on screen and in the PNG,
      and the status line reads `Contours: contour interval 0.01 would draw
      … levels, more than the 2000 allowed; choose a wider interval`, with
      about the range divided by 0.01 in place of the `…`. Type `5`: the
      lines, the key and the status line are as before. Then set Color Range
      to Manual, min `300`, max `290`: the key reads `No contours drawn`
      again. Set min back below max, back to Auto, and clear the interval.
      Failure looks like lines over the bottom of the range only, or a key
      describing lines that are not on the map. `contour-key.test.ts` (`The
      contour key claims no lines that are not drawn (#1484)`) drives both
      cases through the panel, and
      `crates/fieldglass-napi/src/range_rule_tests.rs`
      (`contours_refuse_an_interval_past_the_level_cap`) holds the refusal
      for every contour call.
      The map area is the editor's background, as on screen: dark in Dark
      Modern, white in Light Modern, with the isolines and coastlines clearly
      readable in both (the title and key stay on white). Untick **only**: the
      color bar is back and the key is gone, on screen and in the next PNG.
      Untick Contours with **only** still ticked: the field is back
      on screen and in the next PNG (#1270, #1265). The **only** box and the
      contour interval field go while Contours is off, and leave their room
      empty, so the toolbar does not move when Contours is ticked again
      (#1260). Failure looks like a blank map with Contours off, or an
      interval field still showing.
- [ ] On a file with two grids (`B: samples/0.6.0/two_grids.grib2`: a
      Lambert message, then a lat/lon one), render message 0 and set Compare
      to A − B with Field B on message 1. The status line says "Error: …", and **Export PNG** says "Export
      failed: the last render failed or was canceled; see the status line."
      and saves nothing. **Copy View as JSON** refuses the same way ("View not
      copied: the last render failed or was canceled; see the status line.")
      and copies nothing (#2142). Set Field B to message 0, the same grid: the
      export and Copy View work again (#1187).
- [ ] On the `gfs.grib2` render panel, Export CSV… sits beside Export PNG…
      (#1039). In 0.5.0 a GRIB field's CSV could be exported only from the
      metadata table. The save dialog opens in the file's folder on the PNG's
      name with `.csv`, `gfs_<parameter>_message-<n>.csv`, and the file holds
      the field.
- [ ] On the GRIB difference map above, hover Export CSV…: the tooltip says
      that with Compare on it exports Field A. Click it: the layout prompt
      starts "Compare is on: the CSV holds Field A, not the difference.", and
      the CSV holds message 0's values (u), not u minus v. A CSV of the
      difference is #1111.
- [ ] **Standard-calendar times are still dates** (#1548 regression). On
      `B: samples/0.6.0/ncep_air_daily_2024.nc`, `air`, the `time` stepper
      reads `2024-01-01` at step 0 and `2024-12-31` at the last step, and the
      line under the heading carries the same date. Failure looks like
      `1963536 hours since 1800-01-01 …`: this file states no `calendar`,
      which must still count as standard.
- [ ] **GRIB1 forecasts with no time range are unchanged** (#876
      regression). `B: samples/0.6.0/cmc_pair.grib` reads `+12h` in the Fcst
      column for both messages, and `B: samples/0.6.0/grib1_names.grib1`
      reads `+0h` for all six. Failure looks like `time range 0, …` or an
      empty Fcst cell.
- [ ] **The "Not drawn" table (called "Variables not decoded" before
      #2389) still lists a file's unreadable variables** (#1556 regression). On
      `F: crates/fieldglass-netcdf/tests/fixtures/netcdf4_unsupported_type.nc`
      the table lists `station_info` with `unsupported: HDF5 datatype
      class 6 (compound)` and `visits` with a reason ending
      `(variable-length)`. Under it the legend reads `Fieldglass could not
      read these variables, for the reason given beside each.` and nothing
      more (0.6.0 said these variables "use an HDF5 datatype Fieldglass does
      not decode"; the new legend no longer goes on to say the rest of the
      metadata is complete, since a listed variable can lack an attribute).
      Failure looks like
      the table missing, a variable in both tables, or a legend that claims
      `The rest of this file's metadata is complete` (#1571).
- [ ] **A real NetCDF-4 file reads as it did** (#1556, #1557, #1562, #1805,
      #934 regression). The heap and budget changes, and two refactors of how an
      HDF5 address and a heap ID are read, sit on the path every NetCDF-4
      attribute is read through. Open `S: samples/oisst.nc` in 0.6.2
      and in this build. Both list the same 37 global attributes and the same
      attributes on `time`, `zlev`, `lat`, `lon`, `sst`, `anom`, `err` and
      `ice`, with the same values. There is no "Not drawn" table ("Variables
      not decoded" in 0.6.2) in either. The metadata page appears in about the same time in
      both, no more than a second apart. Failure looks like an attribute
      missing or changed in this build, a new "Not drawn" table, or a
      page that is clearly slower to open.
      A variable's axes come from the same heap, through its
      `DIMENSION_LIST` (#1695, #1698). Render `sst` in both: the axis
      pickers name `time`, `zlev`, `lat` and `lon`, the field is the same
      ocean picture in the same place, and the readout at one point gives
      the same value. Failure looks like a `phony_dim_` axis name, a note
      that a `DIMENSION_LIST` is damaged, or a field 0.6.2 placed and this
      build does not.
- [ ] **A Zarr v3 store renders and its times are dates** (#1630, #1648
      regression). Open `B: samples/0.6.0/air_v3.zarr` with *Fieldglass:
      Open Zarr Store…* in 0.6.2 and in this build. `air` draws the same global
      field in both, and the `time` stepper reads `2024-01-01` at step 0 and
      `2024-12-31` at the last step, with no note beside it. Failure looks
      like a number with units, a `(not shown as a date: …)` note, or a
      store that does not open. Do the same with
      `B: samples/0.6.0/air_v2.zarr`, the same data as a consolidated v2
      store.
- [ ] **An HDF5 file still opens and reads** (#934, #1805 regression). The
      two HDF5 refactors above also sit under every plain `.h5` file.
      Right-click `S: samples/szip2_h5repack.h5`, *Open With…*, *Fieldglass
      Viewer*, and render `dset_szip` (40 by 20, szip). Click the corners:
      they read 0 and 799, and the field rises steadily between them, in
      0.6.2 and in this build. Then open `S: samples/szip2_le_data.h5`. The
      list's Data variables section has the 10 datasets the reader decodes
      (`Array_*`, `Deflate_*`, `Fletcher_*`, `Shuffle_*` and `Szip_*`, each
      `_be` and `_le`), each a row you can click to draw, and the 12
      `Scale_offset_*`, each with no Draw button and reading `Can't be read
      in this build: scaleoffset`; open one's Details and its first line,
      Reason, reads `unsupported: HDF5 filter id 6 is not supported (only
      deflate, shuffle, fletcher32, zstd, and szip are decoded)` (#1855,
      #2057; 0.6.1 listed those 12 as variables, and their Render failed
      with that error). Not read lists the two `Nbit_float_data_*`, which
      read, whole, `Can't be drawn: unsupported: HDF5 floating-point datatype
      with a non-IEEE layout: a float of 20 bits in a 32-bit element, with
      an exponent of 6 bits, a mantissa of 13 bits and exponent bias 31`. `Szip_float_data_le` and
      `Szip_float_data_be` both render, starting 0.333, 0.667, 1.0. Failure
      looks like a dataset that no longer renders, a `Scale_offset_*` row
      that can be clicked to draw, or a reason in the Rust form
      `FloatLayout { … }`.

## 2. A slow render does not freeze VS Code, and Cancel stops it (#1060, #1527)

`F: crates/fieldglass/tests/fixtures/nbm_core_co_apcp.grib2`. Its Mollweide
map takes about a second to draw, long enough to watch. Open it and click
Render on its one message.

- [ ] **The panel says it is drawing, with Cancel.** Pick Mollweide in
      Projection. Within a moment a box in the map's top-left corner, over
      the map, reads `Drawing…`, with a moving bar and a Cancel button, and
      it goes when the map is drawn. A map that draws in under about a tenth
      of a second (switch back to Source projection) shows no box at all.
      Failure looks like no box during the Mollweide draw, a box that stays
      after the map is drawn, or the page moving down when it appears.
- [ ] **The box covers no button (#2687).** Pick Robinson, and while the box
      is up press Controls: the drawer closes. Press it again to open it.
      Then narrow the panel under about 640 px, so the controls go under the
      map, and do the same. In the file's own tab, which has Open in New
      Panel beside Controls, pick Robinson: while the box is up, Open in New
      Panel opens a panel. In none of these does the box cover the color bar.
      Failure looks like the box over Controls, Open in New Panel or the
      color bar, or a press on Controls that does nothing until the map is
      drawn.
- [ ] **The box sits under a kept picture's note.** In Mollweide, set Color
      Range to Manual with min 300 and max 290, so the range is refused and
      the map is faded under a note saying it is the last picture drawn. Set
      Color Range back to Auto: while the map is drawn again, the box shows
      under the note, not over its words. Failure looks like the box over
      the note's text.
- [ ] **VS Code answers while the map is drawn.** Pick Robinson, and at once
      open the Command Palette (Ctrl+Shift+P) and type in it. It opens and
      takes the typing while the map is still being drawn. Before 0.7.0 the
      whole window froze until the map was done.
- [ ] **Cancel stops the drawing and keeps the old picture.** Pick Equal
      Earth and press Cancel in the box before the map is drawn. The box goes
      at once, the status line reads `Canceled. The picture is the one drawn
      before.`, and the previous map stays. Pick Mollweide again at once: it
      starts drawing at once and is drawn as usual: the canceled map stopped
      at its next row. Failure looks like the new map arriving
      after Cancel, no map being drawn after it, or the next map waiting for
      the canceled one to finish.
- [ ] **Canceling again and again does not stall.** Switch Projection
      between Robinson and Mollweide and press Cancel after each, five times
      quickly. Every Cancel answers at once. Then pick Equal Earth and let it
      draw: it is drawn within about two seconds, and no error is shown.
- [ ] **Cancel stops the work, not only the answer (#1527).** Open the
      system monitor (`top`, or Task Manager) beside VS Code. Pick Robinson
      and press Cancel at once. The Code process's CPU drops back within a
      moment, rather than staying busy for the second or so the map would have
      taken. Failure looks like a core held busy after Cancel, or a
      `Developer: Reload Window` suggestion after canceling.
- [ ] **A canceled map leaves its lines alone.** Tick Contours, pick Robinson
      and press Cancel before it is drawn. The contours of the previous map
      stay, and no `Contours:` error line or `No contours drawn` key appears.
      Pick another color map: the contours are drawn again on the new map.
- [ ] **A hidden panel's drawing shows in the status bar.** Pick Robinson and
      at once click another editor tab in the same group, so the panel is
      hidden. The status bar shows a spinner with `Fieldglass: drawing` and
      the panel's tab name until the map is done, then it goes. A panel on
      screen never shows one.
- [ ] A CSV export that runs past about 10 seconds offers Cancel in a
      notification. **Cannot be made by eye** with a committed file: every
      export here ends within a second. `off-thread-panel.test.ts` ("A long
      export offers Cancel in a notification") covers it.

---

---

## 3. Errors say where they happened (#1072)

- [ ] **A decode failure names the message, section and byte.** Open
      `F: crates/fieldglass-grib1/tests/fixtures/hand_matrix_of_values.grib1`
      with *Open With…*, *Fieldglass Viewer*, and click Render on message
      `#0`. The panel's error reads `unsupported: BDS uses
      grid_simple_matrix with matrixOfValues set (NR=1, NC=2): …` as in
      0.6.2, and now ends `(at message 0, section 4, byte 160)`. Failure
      looks like the old text with no place after it, the place said twice,
      or a message number that is not the one clicked.

---

## 4. Every field of a multi-field GRIB2 message is listed (#1840)

`F: crates/fieldglass-grib2/tests/fixtures/rap_multi_field_uv_925mb.grib2`, a
real RAP message holding U then V at 925 hPa in one message (wgrib2 lists them
`178.1` and `178.2`).

- [ ] **priority: both winds are listed and draw differently.** Open the file
      with *Open With…*, *Fieldglass Viewer*. The list has two rows, `#0`
      UGRD and `#1` VGRD, both at the same level and time. Render each: the
      two maps differ (V is not U again). Failure looks like one row, two
      UGRD rows, or two identical maps.
- [ ] **The pair draws arrows.** With U and V picked as the vector pair, the
      arrows draw over the RAP domain with no pairing warning. Failure looks
      like a "not a pair" or level/time mismatch note, or no arrows.

---

## 5. The render panel puts the map first (#1054)

The layout itself is held by `map-first.test.ts`, which measures the map's
place through every control change. What no test can judge is how the panel
looks, so the checks marked **priority** are the ones to look at in the dark,
light and high-contrast themes (*Preferences: Color Theme*).

**`B: samples/0.6.0/gfs_wind.grib2`.** Two messages, 10 m u and v, so Compare
has a Field B and Arrows has a pair. Render message 0, in an editor group
about 1400 px wide.

- [ ] **priority: The map and its color bar are on top.** Under the heading
      (two or three one-line rows) come the map and its color bar, side by
      side, the color bar as tall as the map. The controls are in a drawer on
      the right, with the sections Data, Color, Projection, Overlays, Compare
      and Animate. The status line, the Zonal average and Line plot boxes are
      under the map. Look at it in the dark, light and high-contrast themes.
      Failure looks like a control row above the map, a color bar shorter
      than the map, text or borders that cannot be told from the background
      in one of the themes, or a drawer that runs past the window's bottom
      with no scroll bar.
- [ ] **Nothing under or beside the map moves it.** Note where the map's top
      edge sits against the editor's tab bar. Then tick Line plot and click
      the map, tick Zonal average, tick Contours, Graticule and Arrows, pick
      `Difference (A − B)` in Compare, and pick another colormap. After each,
      the map's top edge is where it was. Failure looks like the map jumping
      down by a line (20 to 50 px) as a row or plot appears.
- [ ] **A hidden field leaves no gap.** In Overlays, tick and untick
      Graticule: its spacing field appears beside it and goes again, and the
      rows under it close up. Do the same with Arrows (the V component and
      arrow spacing) and with Compare (Field B). Failure looks like an empty
      band left in the drawer where the field was.
- [ ] **Sections close one by one and are remembered.** Close Overlays and
      Compare by clicking their names. Change the colormap, which makes Color
      the section last used. Click another editor tab and come back, then
      run *Developer: Reload Webviews*: each time Overlays and Compare are
      still closed, Color is open, and the colormap is kept. Now close Color
      itself, close the drawer with the Controls button and open it again:
      Color stays closed, since you closed it after using it. Failure looks
      like a closed section opening again on its own, or the drawer opening
      on a section you closed.
- [ ] **The Controls button hides the drawer and gives the map its room.**
      Click Controls: the drawer goes, leaving only the button, and the map
      widens into the room. Click it again: the drawer is back as you left
      it. The button can be reached with Tab and pressed with Enter or Space.
- [ ] **The drawer scrolls on its own.** With every section open, put the
      mouse over the drawer and turn the wheel past its bottom. The drawer
      scrolls to its end and stops there; the page and the map do not move.
      Tab through the drawer to its last control (in Animate): the drawer
      scrolls to it, the map stays.
- [ ] **A narrow panel puts the drawer under the map.** Make the editor group
      narrower than about 640 px (split the editor, or drag the sash). The
      map stays at the top, now full width, and the drawer sits under it as a
      sheet across the panel. No control runs past the sheet's right edge.
      The Controls button hides and shows the sheet. Failure looks like the
      drawer squeezed beside a thin map, or controls cut off at the right.

**`S: samples/mirs_swath.nc`, `TPW`.** It has controls this grid cannot use
(see the regression floor), so the "Not available for this grid" line shows.

- [ ] **priority: The reasons open over the map.** Note the map's top edge,
      then open `Not available for this grid` under the heading. The list of
      reasons opens over the map's top, readable on its own background in
      all three themes, and the map does not move down. Close it: nothing has
      moved. Failure looks like the map pushed down by the list, or the list
      text drawn straight onto the map's colors.

**`F: crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2`,
copied.** One message, so two copies of it make a file where the drawn
message matches twice and the panel must ask which one. Copy it first:
`cp crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2 samples/0.6.0/pick.grib2`.

- [ ] **A pick awaited shows the picker, and the focus comes back to
      Controls.** Open `pick.grib2`, render message `#0`, and close the drawer
      with Controls. Close the `pick.grib2` editor tab (keep the render panel
      open), write two copies over the file
      (`cat crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2{,} > samples/0.6.0/pick.grib2`),
      and open `pick.grib2` again. Bring the render panel to the front and
      toggle Flip Y axis (it is in the closed drawer: open the drawer, toggle
      it, close the drawer). The heading reads `No message drawn`, and the
      drawer opens by itself on Data with the Message picker focused. Pick
      `#1`. The message is drawn, the drawer closes again as you left it, and
      pressing Space opens it: the focus is on Controls. Failure looks like
      the picker hidden in a closed drawer, the drawer left open after the
      pick, or Space doing nothing because the focus fell to the page.
- [ ] **A refused pick leaves no focus behind.** Close the `pick.grib2` tab
      and the render panel, copy the single file over `pick.grib2` again, and
      go through the check above up to the Message picker being focused.
      Then, instead of picking, close the `pick.grib2` editor tab, empty the file
      (`: > samples/0.6.0/pick.grib2`), and open it again; the panel says the
      file cannot be read. Pick `#1` from the list it still shows: it is
      refused with the same error, and nothing is drawn. Now run *Developer:
      Reload Webviews*. Pressing Space does not toggle the drawer: the page
      written again was not handed the focus of a pick that never drew.
      Delete `pick.grib2` afterwards.

---

## 6. An unnamed sub-center reads `Sub-center` (#1684)

`F: crates/fieldglass-grib1/tests/fixtures/ecmwf_lfpw_msg0.grib1`, Météo-France
(center 85) with sub-center 105, which WMO Common Code Table C-12 does not name
under it.

- [ ] **The Center column spells it the American way.** Open the file with
      *Open With…*, *Fieldglass Viewer*. Message `#0`'s Center cell reads
      `Toulouse (RSMC) - Météo-France (Sub-center 105)`. Failure looks like
      `Sub-centre 105`, as 0.6 showed it, or no sub-center at all.

## 7. CF projected grids are drawn on the map (#1978)

`F: crates/fieldglass-netcdf/tests/fixtures/cf_projected_mappings.nc`, one
small field (4 x 3 cells, values 0 to 11 counting along each row from the
first stored row) per CF grid mapping, each on its own `x` and `y` axes. Where
each cell lands is checked against GDAL in
`crates/fieldglass-netcdf/tests/cf_projected_mappings.rs`, so these checks
are about what the panel shows, not the exact position.

- [ ] **priority: each placed mapping draws over its region on the map.**
      Open the file and render each variable on the equirectangular map with
      the coastline overlay. `lcc` and `lcc_km` draw the same picture over the
      southwestern United States and northern Mexico (26° to 35° N),
      `lcc_1sp` over the northwestern United States and southern Canada,
      `polar` from the Gulf of Alaska to northern Canada, `polar_south_k`
      over Antarctica and the Southern Ocean, `tmerc` as a small patch on
      the German and Czech border near 50.4° N 12.5° E, `laea` over southern
      England, the Channel and northern France, and `merc` over the Bay of
      Bengal. The caption names the
      family (Lambert, polar stereographic, transverse Mercator, Lambert
      azimuthal, Mercator), not `source`. Failure looks like a field shown
      without a map, or a field off West Africa near 0° N 0° E, which is
      metres read as degrees.
- [ ] **The first stored row is where the file puts it.** In `lcc` the value
      0 cell is the southwest corner, since its `y` axis runs south to north;
      in `lcc_1sp` the value 0 cell is the northwest corner, since its `y`
      runs north to south. Probe each corner. Failure looks like the field
      drawn upside down.
- [ ] **What cannot be placed is shown without a map.** `lcc_ellipsoid`
      (WGS 84, until #1982), `lcc_no_earth` (no figure of the Earth) and
      `lcc_uneven` (uneven `x`) each render in their own grid, captioned
      `source`, as every one of these mappings did in 0.6.2. Failure looks
      like any of them on the map. So do `lcc_prime_meridian` (longitudes
      from Paris) and `lcc_ellipsoid_nan_axis`, which shows without a map
      and without an error although its `x` holds a NaN. `lcc_nan_axis`,
      which would be placed, shows an error naming `x_lcc_nan_axis`.
- [ ] **priority: a Lambert grid south of the equator lands where it is.**
      Render `lcc_south` on the equirectangular map with coastlines: it
      covers northwestern and central Australia, about 15° to 23° S and
      120° to 135° E. Then open
      `F: crates/fieldglass-grib2/tests/fixtures/southern_lambert.grib2` the
      same way: it covers the Great Australian Bight and the coast west of
      it, about 31° to 35° S and 120° to 126° E. Failure looks like either
      one somewhere else or blank, as the GRIB file was in 0.6.2.

---

## 8. A reduced grid over part of a circle says it isn't supported yet (#1967)

The wording and the error code at every refusal are held by
`crates/fieldglass/tests/non_finite_geometry.rs` (the four reduced arms, the
N32 ending at 354.375°, and the area cuts). What no test sees is that the
panel shows the decode refusal. The placement refusal is in "No manual
check".

**`F: crates/fieldglass/tests/fixtures/reduced_gg_n32_sub_area.grib2`.** An
area cut eccodes wrote: an N32 reduced Gaussian grid cut to 0..90°, its list
still counting each full circle.

- [ ] **Decoding says it is not supported yet.** Open it with *Open With…*,
      *Fieldglass Viewer*, and click Render on message `#0`. The error reads
      `unsupported: the "reduced_gaussian" grid covers only part of a
      circle of latitude, and this build cannot yet decode a reduced grid that
      does when its list counts each full circle (Code Table 3.11 code 1): it
      stores 1586 of the 6114 points the list adds up to (at message 0)`.
      Failure looks like `parse error: reduced grid of 64 rows = 6114 points
      disagree with the GDS-declared 1586 data points`, the 0.6.2 text.

---

## 9. An integer variable reads as whole numbers (#1950)

`F: crates/fieldglass-netcdf/tests/fixtures/hdf5_szip2_h5repack.h5`, an int32
variable `dset_szip` with no scale or offset, and
`crates/fieldglass-netcdf/tests/fixtures/cf_packed_data.nc`, an int16 `temp`
that a `scale_factor` and `add_offset` unpack to kelvin.

- [ ] **The integer reads without decimals.** Open the `.h5` file with
      *Open With…*, *Fieldglass Viewer*, and render `dset_szip`. Click
      near the four corners. The readout's values are `0`, `19`, `780` and
      `799`. The color bar's end labels read `0` and `799`, the ticks
      between them are whole numbers, the status
      line reads `range 0 … 799`, and the Color section's range fields hold
      `0` and `799`. Failure looks like `0.0000` and `799.00`, as 0.6 showed.
- [ ] **A scaled integer keeps its decimals.** Open the `.nc` file and render
      `temp`. Click a cell. The value reads with decimals and units, such as
      `262.19 K`, and the color bar's labels have decimals too. Failure looks
      like a whole number of kelvin.

---

## 10. A time on a climate model's calendar shows the model's dates (#1033)

The arithmetic is held to cftime by `fieldglass_core::cf::time`'s tests and
`cf-calendar.test.ts`, which also drives the steppers, rails and line plot.
What those cannot judge is whether the dates read sensibly in the panel. No
committed file has a non-Gregorian time with more than one step, so build
one: four times on each of `360_day`, `noleap` and `none`, and one whose
calendar is defined by `month_lengths`.

```sh
python3 - <<'EOF'
import netCDF4
import numpy as np

with netCDF4.Dataset("samples/0.6.0/calendars.nc", "w") as d:
    d.createDimension("lat", 2)
    d.createDimension("lon", 2)
    d.createVariable("lat", "f8", ("lat",))[:] = [0, 10]
    d["lat"].units = "degrees_north"
    d.createVariable("lon", "f8", ("lon",))[:] = [0, 10]
    d["lon"].units = "degrees_east"
    for name, attrs in [
        ("t360", {"calendar": "360_day"}),
        ("tnoleap", {"calendar": "noleap"}),
        ("tnone", {"calendar": "none"}),
        ("tdefined", {"month_lengths": np.array([30] * 11 + [35], "i4")}),
    ]:
        d.createDimension(name, 4)
        t = d.createVariable(name, "f8", (name,))
        t.units = "days since 2000-01-01"
        t.setncatts(attrs)
        t[:] = [0, 59, 360, 1460]
        v = d.createVariable("v_" + name, "f4", (name, "lat", "lon"))
        v[:] = np.arange(16, dtype="f4").reshape(4, 2, 2)
EOF
```

- [ ] **The 360_day steps read 360-day dates.** Open
      `B: samples/0.6.0/calendars.nc` with *Open With…*, *Fieldglass Viewer*
      and render `v_t360`. Step the time through its four values: the stepper
      and the subtitle read `2000-01-01`, `2000-02-30`, `2001-01-01` and
      `2004-01-21`. Failure looks like `2000-02-29` or `2000-12-26` (the
      Gregorian count), or `59 days since 2000-01-01` (0.6.2's number).
- [ ] **The noleap steps read noleap dates.** Render `v_tnoleap` and step it:
      `2000-01-01`, `2000-03-01`, `2000-12-27` and `2004-01-01`. Failure looks
      like `2000-02-29` or `2003-12-31`.
- [ ] **A time × latitude section and a line plot tick at round 360-day
      dates.** On `v_t360`, choose a section of time against latitude, then
      probe a point and plot the line along time. Each time label is a date,
      every one on the 1st (or the 16th) of a month, and none is the 31st of
      any month. Failure looks like numbers, or a 31st.
- [ ] **`none` and `month_lengths` still read numbers.** Render `v_tnone` and
      step to the third value: it reads `360 days since 2000-01-01`. Render
      `v_tdefined`: its time reads as numbers too, with the note `not shown as
      a date: its calendar is one the file defines with month_lengths` beside
      it. Failure looks like a date on either.
- [ ] **ERSST reads its 360-day date.** Open
      `F: extension/src/test/fixtures/ersst_v5_187001_cdf1.nc` and render
      `sst`. The subtitle ends `time 1870-01-01`. Failure looks like `time 0
      minutes since 1870-01-01 00:00`, as 0.6.2 showed it.

---

## 11. GRIB1 ensemble members show which member they are (#1793)

`F: crates/fieldglass/tests/fixtures/uv_members.grib1`, five wind messages
built from GRIB1 ensemble members: `#0` to `#2` from ECMWF's local definition
1 (`10u` member 1, `10v` member 1, `10v` member 7), and `#3` and `#4` from
NCEP's ensemble extension (UGRD `p1`, VGRD `p5`).

- [ ] **The list shows each member.** Open the file with *Open With…*,
      *Fieldglass Viewer*. The rows of the list beside the map (#1055) end
      `member 1`, `member 1`, `member 7`, `member 1` and `member 5`, top to
      bottom. Failure looks like a row with no member, as 0.6 showed for
      every GRIB1 file.
- [ ] **Two members' arrows say so.** Render `#0` and turn on Arrows with
      `#2` as the V component. The arrows draw, with a note that says
      `U is member 1 and V member 7.` Pick `#1` as the V component instead:
      the note goes. Failure looks like no note for `#2`, or a note for `#1`.
- [ ] **An analysis shows no member.** Open
      `crates/fieldglass-grib1/tests/fixtures/spectral_simple_t63.grib1`, an
      ECMWF analysis that eccodes reads `number` 0 from. Its row names no
      member. Failure looks like `member 0`.

---

## 12. An ICON field says where its positions are (#1985)

The template, the values and the `grid_unresolved` placement are held by
`crates/fieldglass-grib2/tests/unstructured_grid.rs`, the eccodes snapshots of
the three ICON fixtures and `crates/fieldglass/tests/placement.rs`; the
reason's wording by `extension/src/test/suite/unrenderable.test.ts`. What no
test sees is the panel around it.

**`F: crates/fieldglass-grib2/tests/fixtures/icon_d2_t_2m.grib2`.** DWD's
ICON-D2 2 m temperature, one message on grid 3.101 with no positions in it.

- [ ] **The message lists, and the panel says why it isn't drawn.** Open it
      with *Open With…*, *Fieldglass Viewer*. Message `#0` is listed as `TMP`.
      Its row reads that the grid's cell positions are in a separate file,
      which Fieldglass can't open alongside this one yet. Failure looks like
      `this message can't be drawn`, a Render button, or an error.

## 13. Flip Y and the polar hemisphere still reach the renderer (#1075)

The options a render takes are typed now, and the extension sends Flip Y as
an orientation (`"north_up"` or `"flipped"`) instead of a boolean. A name the
renderer doesn't know throws with the nearest one suggested; that is held by
`an_unknown_option_name_throws_with_the_nearest` in `fieldglass-napi`,
`tests/node/reduced.mjs` for the browser module, and the
`an_unknown_name_is_refused_with_the_nearest` test in `render.rs`. What no
test sees is the panel's own toggles.

**`S: samples/gfs.grib2`.** A global lat/lon grid, north at the top.

- [ ] **Flip Y turns the map over and back.** Render the first message in the
      source view. North America is in the upper half. Tick Flip Y: it is in
      the lower half, and the color bar and the probe still agree with the
      cell under the pointer. Untick it: the first picture comes back.
      Failure looks like a picture that does not move, or one that is upside
      down with Flip Y off.
- [ ] **The south pole view is the south pole.** Pick Polar stereographic,
      then the south hemisphere. Antarctica is at the center. Switch to
      Orthographic and back to Polar stereographic. Failure looks like an
      error popup naming a preset, or the north pole drawn with south chosen.

---

## 14. A file opens as one tab, with its fields listed beside the map (#1055)

Which page opens, what a pick keeps, the keyboard and Open in New Panel are
held by `extension/src/test/suite/one-editor.test.ts`; the list's markup by
`extension/src/test/suite/inventory.test.ts`. What no test judges is how the
page reads and feels. Open each file with *Open With…*, *Fieldglass Viewer*.

**`F: crates/fieldglass-grib1/tests/fixtures/ensemble_member_ecmwf.grib1`.**
31 messages.

- [ ] **Many fields open on the list.** One tab opens, the list at the left
      and `Pick a field from the list to draw it.` where the map goes. No
      second tab or panel opens. Failure looks like a second tab, a map drawn
      before a pick, or a separate metadata page.
- [ ] **A pick draws in place and keeps the view.** Click a row: it draws in
      the same tab and the row is marked. Set Mollweide, a colormap and
      Coastlines, zoom in, then click another row. The new field draws with
      the same projection, colormap, overlays and zoom, and the range
      refills on Auto. Set the range to Manual and pick again: the range
      stays. Failure looks like any setting reset, or the page reloading.
- [ ] **The keyboard works.** Tab into the list. Up and Down, Home and End
      move between rows; Enter draws the row and the focus stays on it.
      Failure looks like the focus jumping to the top of the page.
- [ ] **Details and the list's toggle.** A row's *Details* opens its keys.
      *‹ Contents* hides the list and the map takes the width. It stays
      hidden after a reload and comes back when clicked. Failure looks like
      the list back after a reload, or the map not widening.
- [ ] **Narrow.** Drag the editor narrow (or split it): the list moves above
      the map and the map keeps the full width. Failure looks like the map
      squeezed to a sliver beside the list.
- [ ] **Open in New Panel.** With a row drawn, *Open in New Panel* opens the
      field in a panel of its own with the same view, and no list. Failure
      looks like a blank panel or a reset view.

**`F: crates/fieldglass-grib2/tests/fixtures/complex_regular_latlon.grib2`.**
One message.

- [ ] **One field opens drawn.** The map is drawn at once, the list beside
      it with its one row marked. Failure looks like the list waiting for a
      pick.

**`F: crates/fieldglass-grib2/tests/fixtures/bifourier_ellipse_ieee32.grib2`.**
One bi-Fourier message, which Fieldglass can't draw yet.

- [ ] **A file with nothing to draw keeps its metadata page.** Its one
      message can't be drawn, so the metadata page opens and says why.
      Failure looks like an empty map page.

**`F: crates/fieldglass-netcdf/tests/fixtures/oisst_avhrr_v2.nc`** and the
Zarr store **`F: crates/fieldglass-zarr/tests/fixtures/stores/cf_v2`**
(*Fieldglass: Open Zarr Store*).

- [ ] **The xarray-style list.** Dimensions show as `name: size` chips;
      Coordinates and Data variables are separate sections; a coordinate's
      row says it can't be drawn because it is a coordinate. Clicking a data
      variable draws it in place. The store's tab is named `cf_v2`. Failure
      looks like a coordinate offered as drawable, or a pick opening a
      second tab.
- [ ] **known:** a NetCDF or Zarr page waiting for a pick also shows an
      empty Variable picker in the controls. Record it; it doesn't block.

---

## 15. A variable this build can't read is shown, not hidden (#1136)

Which variables are marked, and with what, is held by
`crates/fieldglass/tests/unreadable_variables.rs`, the conformance cases
`unreadable/variables` and `unreadable/decode_slice`, and
`extension/src/test/suite/render.test.ts`; the picker's disabled option and
its text by `extension/src/test/suite/render-panel-script.test.ts`, and the
list's row without a Draw button by
`extension/src/test/suite/inventory.test.ts`. What no test sees is how it
looks.

**`F: crates/fieldglass-netcdf/tests/fixtures/hdf5_scale_offset_listing.h5`.**
`packed` is stored through HDF5's scale-offset filter, which Fieldglass
doesn't decode; `field` reads.

- [ ] **The list shows it, and won't draw it.** Open the file with
      *Open With…*, *Fieldglass Viewer*. In the list beside the map,
      `packed` has no Draw button and reads `Can't be read in this build:
      scaleoffset`. Tab to its Details and press Enter: the first line,
      Reason, names HDF5 filter id 6 (#2057). `x` is under Coordinates and
      reads the same. Failure looks like `packed` missing, a row that tries
      to draw it and fails, `Can't be drawn: can't be read`, or `x` under
      Not read.
- [ ] **The picker lists it, and won't pick it.** Click `field` in the
      list to draw it, then open the Variable picker. `packed` is in it,
      grayed out, reading `packed (can't be read in this build:
      scaleoffset)`, and choosing it does nothing. Hover it: the tooltip names HDF5 filter id 6. Failure
      looks like `packed` missing from the list, or a choice of it that
      tries to draw and fails.

---

## 16. Views come back after a window reload (#1065)

`extension/src/test/suite/view-reload.test.ts` opens panels and editors again
the way VS Code does after a reload, from the state the page saved, and holds
the picture, the field and every control to what they were. It can't run a
real *Developer: Reload Window*, which restarts the test host, so that step is
checked here. `extension/src/test/unit/view-record.test.ts` holds the saved
record's reading and writing.

**`F: crates/fieldglass-grib1/tests/fixtures/ensemble_member_ecmwf.grib1`
(31 messages) and `extension/src/test/fixtures/netcdf4_dimscale.nc`.**

- [ ] **priority: A render panel comes back.** Open the GRIB1 file, draw its
      third message, change the colormap and the projection, zoom in, and use
      *Open in New Panel*. Open the NetCDF file, draw `temperature`, step its
      time to a later index, and open it in a new panel too. Run
      *Developer: Reload Window*. Both panels come back on the same message
      and the same time step, with the same colormap, projection and window
      on the map. Failure looks like a panel that is gone, blank, on another
      message or step, or back on its defaults.
- [ ] **The editor comes back drawing its field.** With the GRIB1 file's
      editor on its third message, reload the window. The editor draws the
      third message, with its row marked in the list, rather than opening on
      the list with nothing drawn.
- [ ] **A file gone meanwhile is said, not hidden.** Open a render panel,
      close VS Code, move the file away, and open VS Code again. The panel
      reads `Nothing drawn` and says the file could not be read again,
      naming it. Failure looks like a blank tab or a panel that vanished.
- [ ] **A file that comes back brings the panel back.** Continue from the
      last check: close VS Code, move the file back where it was, and open
      VS Code again. The panel comes back drawing its field, with its view.
      The refusal page runs no script and saves nothing, so this relies on
      VS Code keeping the state it handed the panel the first time; no
      automated test can see that. Failure looks like the panel still
      reading `Nothing drawn`, a blank tab, or another field drawn: record
      which, since it decides whether a refused view is lost for good.

**`B: samples/0.6.0/air_v2.zarr`.**

- [ ] **A Zarr store comes back.** Open it with *Fieldglass: Open Zarr
      Store*, draw `air`, step its time to a later index and set a colormap,
      then use *Open in New Panel*. Reload the window. The store's page comes
      back with its list, drawing `air` at the same time step, and the panel
      comes back on the same step and colormap. Failure looks like either tab
      gone, blank, on its first time step, or the page on its list with
      nothing drawn.

**`B: samples/rtofs_ice.nc`** (fetched by section 0's setup; a 60 MB
tripolar grid that takes seconds to draw on an orthographic map).

- [ ] **A tab shown again is not drawn again.** Draw `ice_coverage` on the
      orthographic projection and wait for the map. Switch to another tab and
      back. The map is back at once, without `Rendering…` in its corner.
      Failure looks like the map being drawn again from scratch.

---

## 17. An ICON field with its CLAT and CLON in the file is drawn (#420)

Pairing, the four-part match, the refusals and the placed probe are held by
`crates/fieldglass/tests/unstructured_attach.rs`, both hosts by the conformance
suite's `icon_attached` subject, and the render panel by
`extension/src/test/suite/icon-placed.test.ts`. What no test sees is the map.

**`F: icon_d2_with_grid.grib2`**, built from the three ICON fixtures in
`crates/fieldglass-grib2/tests/fixtures/`:
`cat icon_d2_clat.grib2 icon_d2_clon.grib2 icon_d2_t_2m.grib2 > icon_d2_with_grid.grib2`.

- [ ] **The temperature is drawn over Germany.** Open it with *Open With…*,
      *Fieldglass Viewer*. Messages `#0` and `#1` are the CLAT and CLON, and
      still say their cell positions are in a separate file. Pick `#2` in the list.
      The 2 m temperature covers Germany and its neighbors, from about 43° to
      58° N and 4° W to 20° E, cooler over the Alps, with no stripes or
      holes inside the domain. The probe at a point inside it reads a
      temperature near the colors around it. Contours and Arrows read "not
      available". Failure looks like a refusal, a single row of colors, or a
      field off the coast of Africa (latitudes and longitudes swapped).
- [ ] **priority** **It opens on a map, and the picker has no source view**
      (#2083). With `#2` still open, the Projection picker reads
      Equirectangular and lists the maps but no "Source projection". The
      first draw fills the domain as a map about 941 by 576 pixels, not a
      strip one pixel tall. Choose Mollweide, then Equirectangular again:
      each draws the field, and none shows a refusal. Failure looks like a
      thin band of colors, "Source projection" in the list, or an
      `unsupported` refusal on the first draw. The default size and the
      refusals are held by `crates/fieldglass/tests/unstructured_attach.rs`
      and the conformance suite's `icon_attached` and `attach_grid` cases;
      what no test sees is that the map looks right.

## 18. A zipped Zarr store opens in the editor (#2066)

That the archive reads as its unzipped store does, value by value, is held by
`crates/fieldglass-zarr/tests/zipped_stores.rs` and
`extension/src/test/suite/zarr-zip.test.ts`, which also holds the page of a
ZIP archive with no store in it. What no test sees is that VS Code offers the
editor for the file, and how the pages look.

**`F: crates/fieldglass-zarr/tests/fixtures/zips/v3_nested.zarr.zip`.** The
`v3_nested` store zipped by zarr-python, with `temp` (5 by 7, some chunks
left out) and `sub/inner`.

- [ ] **It opens by double-click.** Open the file from the Explorer. It opens
      in the Fieldglass Viewer without *Open With*, drawing `temp`, its one
      array with a map, with the list beside it under a `Zarr` label naming
      `temp` and `sub/inner`. Failure looks like VS Code's binary-file
      warning, or a page with only a badge.
- [ ] **It draws as the store does.** The map is captioned as a Zarr slice,
      and its cells match those of
      `crates/fieldglass-zarr/tests/fixtures/stores/v3_nested` opened with
      *Fieldglass: Open Zarr Store* and drawn the same way, including the
      blank cells where chunks were left out. Failure looks like a refusal, an
      all-blank map, or cells that differ.

**Any `.docx` or `.xlsx` file** (a ZIP archive with no store in it).

- [ ] **It is refused on the page.** Open it with *Open With…*, *Fieldglass
      Viewer*. The page has a ZIP badge in the warning color, says Fieldglass
      can't read a Zarr store from this ZIP archive, gives the reason, and
      shows the first 32 bytes, starting `50 4b 03 04`. No error
      notification appears. Failure looks like an `Unknown` or `Zarr` badge
      with nothing under it, or a notification.

---

## 19. 16-bit floats are drawn, HDF5 and GeoTIFF (#2064)

The HDF5 values, both byte orders, the chunked fill and the `_FillValue` mask
are held by `crates/fieldglass-netcdf/tests/hdf5_float16.rs` against h5py,
and the drawn map's hashes by the napi characterization golden. The GeoTIFF
values are held against GDAL by `crates/fieldglass-geotiff/tests/decode.rs`,
and the no-data rounding and its listing by `arrays.rs`. What no test sees is
the extension listing and drawing the files.

**`F: crates/fieldglass-netcdf/tests/fixtures/hdf5_float16.h5`.** Four
`float16` datasets on invented axes, so each is drawn in its own grid.

- [ ] **Every variable is listed and draws.** Open it with *Open With…*,
      *Fieldglass Viewer*. The list holds `half_le_contiguous`,
      `half_be_contiguous`, `half_chunked_fill` and `half_be_chunked`, each
      with a Draw button, and nothing under what could not be read. Failure
      looks like any of them listed as unreadable with `<f2` or `>f2`.
- [ ] **Unwritten chunks show as the fill.** Draw `half_chunked_fill`. Its
      top two rows hold values, its middle two rows and the right half of
      the bottom two are blank (masked), and the probe on the top row's
      second cell reads about 0.3333. Draw `half_be_chunked`: every cell but
      the top-left 2 x 3 block probes 0.5, and none is blank. Failure looks
      like a blank `half_be_chunked` cell, or a value of -10000 in
      `half_chunked_fill`.

**`F: crates/fieldglass-geotiff/tests/fixtures/tiles_be_f16_deflate_pred3.tif`.**
The 64 x 48 CHIRPS crop of January 2020 rainfall, stored as `Float16` with
the floating-point predictor; the sea is no-data.

- [ ] **The band draws, with the sea blank.** Open it with *Open With…*,
      *Fieldglass Viewer*, and draw `band_data`. Land shows rainfall in
      millimeters, the sea is blank, and the probe over the sea reads no
      value. Open `strips_le_f32.tif` from the same folder beside it: the
      two maps look the same, and a probe on one land cell reads the same
      to about three significant figures. Failure looks like a refusal
      naming `Float16`, a sea of -10000, or noise where the land should be
      (the predictor undone wrong).

---

## 20. A HEALPix grid stated off 45° is drawn turned, and says so (#2061, #2103)

That every point of the resample grid reads the pixel healpy puts there is
held by `crates/fieldglass-grib2/tests/healpix_rotation.rs`, and the probe by
`a_turned_healpix_grid_is_probed_where_it_lands` in
`crates/fieldglass/tests/synthesized_grids.rs`. What no test sees is the map.

**`F: crates/fieldglass-grib2/tests/fixtures/healpix_n4_ring.grib2`** (`Lo`
45°, the standard grid) **and `healpix_n4_ring_lo0.grib2`** (the same bytes
with `Lo` 0°). Each pixel holds its own number, so the values rise from north
to south and eastward along each ring.

- [ ] **priority. The Lo 0 map is the standard one moved 45° west.** Open
      both and draw each on the equirectangular projection, side by side.
      The Lo 0 map shows the same pattern shifted west by 45°, a little over
      three of its 26 columns, and wrapped round at the date line. Failure
      looks like two identical maps, as 0.6.2 drew them, or a shift east.
- [ ] **The probe reads the moved pixel.** On each map, click the cell at
      about 76°N, 0°E (the second row, first column). The standard file reads
      `4` and the Lo 0 file reads `0`. Then click about 7°S, 42°E (the eighth
      row, fourth column): `106` and `108`. Failure looks like the same value
      on both maps.
- [ ] **The turned map says so, and the standard one doesn't (#2103).**
      Under the Lo 0 map's heading, a line reads that the grid states 0°
      where the standard grid has 45°, so it is drawn turned 45° west,
      followed by a sentence about the eccodes GRIB2 sample. Under the
      standard map there is no such line. Open
      `healpix_n2_nested_lo100p5.grib2` too: its line says turned 55.5°
      east, with no sentence about the sample. Then use Open in New Panel
      on the Lo 0 map: the new panel shows the same line. Failure looks
      like no line, a line on the standard map, or the line cut off or
      overlapping the map. In both the editor and the new panel,
      dragged narrow too (#2672): the line is cut short, with the whole note
      as its tooltip; a click opens the note over the map, and so do Tab to
      the line and Enter or Space; the same closes it, and the map does not
      move. Escape closes it too, with the focus on the line, and so does a
      click elsewhere (#2731); a click on the map that closes it reads no
      value. Picking another message in the editor shows its note closed.
      `crates/fieldglass/tests/synthesized_grids.rs`,
      `extension/src/test/suite/healpix-turned.test.ts` and
      `header-disclosures.test.ts` hold the text and the layout; what they
      don't see is a real key press and how it reads on the page.
- [ ] **A HEALPix message Fieldglass won't place says why in its row
      (#2119).** Open `healpix_n4_ring_refused.grib2`, three messages. Each
      row has no Render button, and in its place a line gives the reason:
      the first that `Lo` is coded missing, the second that grid point
      position 6 is reserved, the third that only position 4 can be placed.
      Nothing is drawn. Failure looks like a Render button, a blank or
      "can't be drawn" reason, or a reason that says the grid declares no
      points. `healpix-turned.test.ts` holds the words; what it doesn't see
      is how the rows read.

---

## 21. Open Zarr Store from the Explorer menu (#2063)

`extension/src/test/suite/zarr-store.test.ts` holds that the command given a
folder opens it without the picker, and that the menu entry is contributed for
`.zarr` folders. What no test sees is VS Code's right-click menu.

**`B: samples/0.6.0/air_v3.zarr`.**

- [ ] **The menu offers it.** Right-click the folder in the Explorer.
      *Open Zarr Store...* is in the menu, and choosing it opens the store's
      page with no folder picker. Failure looks like no entry, or a picker.
- [ ] **Other folders and files don't get it.** Right-click an ordinary folder
      and a file. Neither menu has the entry. *Fieldglass: Open Zarr Store...*
      from the command palette still asks for a folder.
- [ ] **The suffix is matched in any case.** Copy `air_v3.zarr` to
      `Store.ZARR` and right-click it. The entry is in the menu and opens the
      store. Failure looks like no entry (VS Code itself evaluates the `when`
      clause, so no test sees it).
- [ ] **A selection opens each store.** Select `air_v3.zarr` and `air_v2.zarr`
      together, right-click one and choose the entry. Both stores open, each
      in its own tab. Failure looks like one tab, or the picker.
- [ ] **A remote window offers it too (#2133).** Needs a Remote-SSH, WSL or
      Dev Container window with the extension installed on the remote and a
      `.zarr` folder there (copy `air_v3.zarr`). VS Code names the folder
      `vscode-remote:` in the Explorer and the extension host sees `file:`, so
      only a real remote window proves both. Right-click the folder.
      *Open Zarr Store...* is in the menu and opens the store. Failure looks
      like no entry, or a "skipped" warning naming the folder.
      `extension/src/test/unit/store-schemes.test.ts` holds the `when` clause
      against the handler's scheme list, not the window.

---

## 22. Open in Fieldglass from the Explorer menu for TIFF files (#1980)

`extension/src/test/suite/geotiff.test.ts` holds that the command given a
file opens it in the TIFF editor, that a selection opens each TIFF in it and
names what it skipped, and that the menu entry is contributed for `.tif` and
`.tiff` files. What no test sees is VS Code's right-click menu.

**`F: crates/fieldglass-geotiff/tests/fixtures/strips_le_f32.tif`** (the
CHIRPS crop) **and `scaled_i16_3band.tif`.**

- [ ] **The menu offers it on a TIFF.** Right-click `strips_le_f32.tif` in
      the Explorer. *Open in Fieldglass* is in the menu, and choosing it
      opens the file in the Fieldglass Viewer, drawing its map. Failure looks
      like no entry, or the file opening as an image or as binary.
- [ ] **Other files and folders don't get it.** Right-click a `.nc` file, a
      `.json` file and a folder. None of the menus has the entry, and the
      command palette doesn't list *Fieldglass: Open in Fieldglass*.
- [ ] **A folder named like a TIFF doesn't get it.** Make a folder named
      `x.tif` and right-click it. The menu has no *Open in Fieldglass*.
      Failure looks like the entry, which would then refuse the folder.
- [ ] **A TIFF's suffix is matched in any case.** Copy `strips_le_f32.tif`
      to `CHIRPS.TIFF` and right-click it. The entry is in the menu and opens the
      file. Failure looks like no entry (VS Code evaluates the `when` clause
      itself, so no test sees it).
- [ ] **A selection opens each file.** Select both fixtures, right-click one
      and choose the entry. Each opens in its own tab. Failure looks like one
      tab, the second replacing the first.
- [ ] **A remote window offers it too.** If a Remote-SSH, WSL or Dev
      Containers window is at hand, open the fixtures folder there and
      right-click `strips_le_f32.tif`. The entry is in the menu and opens the
      file, as *Open With…* does there. Failure looks like no entry. Without
      a remote window, record this step as not run.

---

## 23. A grid round every longitude opens centered on the prime meridian (#2058)

That the boxes are -180° to 180° is held by
`crates/fieldglass/tests/lookup_grid_extent.rs` on these fixtures, and the
pole and belt cases of the projected families by `grid_geometry.rs`. What no
test sees is the first view the extension draws from that box.

**`F: crates/fieldglass-netcdf/tests/fixtures/rtofs_tripolar_fold.nc`**
(`ice_coverage`, a ring of ocean cells from 47°N to the pole) **and
`mirs_swath_n21.nc`** (`TPW`, a swath that passes over the south pole).

- [ ] **priority. The ring opens on the whole circle, centered on 0°.** Open
      the fold file, draw `ice_coverage` on Equirectangular with the
      graticule on. The map runs from 180°W at its left edge to 180°E at its
      right, with 0° in the middle. Failure looks like a left edge near
      15°W, where it was before this fix.
- [ ] **The swath over the pole does the same.** Open `mirs_swath_n21.nc` and
      draw `TPW` on Equirectangular. The map again runs 180°W to 180°E,
      from about 90°S to 67°S. Failure looks like a left edge near 30°W.
- [ ] **A window that only reaches the pole keeps its own extent.** Open
      `F: crates/fieldglass-netcdf/tests/fixtures/rtofs_tripolar_arctic.nc`,
      draw `ice_coverage` on Equirectangular. The map runs from about 29°E to
      299°E (61°W), as before this fix. Failure looks like a map from 180°W
      to 180°E with most of it empty. Close to the pole every cell reaches
      every meridian, so the fix counts a cell only where it reaches the
      gap's middle meridian more than four times the grid's reach from the
      pole. This window's gap is 90° wide, and no cell does. A window
      whose gap is under about 28° would open on the whole circle instead.

## 24. NetCDF reads through the same code as a Zarr store (#1807)

That every display of every committed NetCDF and HDF5 fixture is unchanged
was checked by a before/after run over 119 files and is held by the napi
characterization golden. The NetCDF and Zarr twins of the RTOFS window
drawing the same pixels are held by
`a_curvilinear_slice_draws_as_its_zarr_twin_does`, and one placement build
per file by `rtofs_repaints_from_its_memos`. What no test sees is the full
RTOFS grid in the extension, which is 15 times the committed window.

**`B: samples/rtofs_ice.nc`** (fetched by section 0's setup; the 60 MB
global tripolar grid, its rows stored south to north).

- [ ] **priority. The source view faces north up.** Open it, draw
      `ice_coverage` on Source. The Arctic sea ice is at the top and the
      Antarctic ice at the bottom. Failure looks like the map upside down,
      Antarctica at the top, which is what 0.5.0's manual pass found before
      the row order was read.
- [ ] **Stepping between fields reads, but does not place, again.** Draw
      `ice_coverage` on Orthographic and wait for the map. Switch to
      `ice_thickness`, then `ice_temperature`, then back. Each draws in about
      a second, much faster than the first map. Then change the colormap:
      the map changes at once. Failure looks like every switch taking as
      long as the first map.
- [ ] **Compare draws.** Compare `ice_thickness` against `ice_coverage`
      (A minus B) on Source. The map draws, north up, and a probe on the ice
      reads A, B and their difference. Failure looks like a refusal that the
      two grids differ, or an upside-down map.

**`F: crates/fieldglass-netcdf/tests/fixtures/hdf5_chunk_past_ceiling.h5`.**

- [ ] **A variable that can't be read says which one.** Open it and draw
      `deflate_f8_bomb`. The refusal says the chunks decode to more than one
      chunk may, and names `variable "deflate_f8_bomb"`. Failure looks like a
      refusal that names no variable.
- [ ] **The refusal doesn't call the file fine (#2508).** The same refusal
      ends "The file may be fine, or it may be damaged." The chunk's size is
      one the file states, and this one is damaged: its 17 bytes can't hold
      what it states. Failure looks like "The file itself is fine."

## 25. A list of strings is shown one string at a time (#1733)

What each list holds, element by element, is held against netCDF4-python
and h5py by `the_attribute_listing_gives_each_string_of_a_list`, and the
boxes, marks and one-line title in a real webview by
`string-list-attributes.test.ts`. What no test judges is whether the page
reads well.

**`F: crates/fieldglass-netcdf/tests/fixtures/h5py_string_attributes.h5`**
(Open With, Fieldglass Viewer; it has nothing to draw, so it opens on the
file page).

- [ ] **A newline and a tab are marks inside their string.** In Global
      attributes, `control_list` shows two boxes, `line1⏎line2` and
      `tab→here`, each on one line. The `⏎` and `→` are dimmer than the text
      around them, and hovering over one names it, newline or tab. Hovering
      over the cell shows `"line1\nline2", "tab\there"`. Failure looks like
      that quoted form in the cell, or a box broken over two lines.
- [ ] **A list of one string is that string.** `one_element` reads `solo`,
      with no box. `vlen_list` shows `x` and `yz`, and `fixed_list` `ab` and
      `cde`, each in its own box.

**`F: crates/fieldglass-netcdf/tests/fixtures/netcdf4_string_attributes.nc`**
(opens on the map, with the list beside it).

- [ ] **A comma and quotes are inside their string.** Open `temperature`'s
      Details in the list. `flag_meanings_list` shows three boxes: `good`,
      `suspect, flagged` and `quoted "bad"`, with no backslash. Failure looks
      like `"good", "suspect, flagged", "quoted \"bad\""`, or
      `suspect, flagged` split over two boxes.
- [ ] **The file's own attributes too.** Under Attributes, `keywords` shows
      `one` and `two` in two boxes.

**`F: crates/fieldglass-netcdf/tests/fixtures/h5py_many_empty_strings.h5`**
(opens on the file page).

- [ ] **A list of 100,000 empty strings stays small.** `empties` shows a few
      boxes reading `empty` in italics and `+N more` after them. Opened, it
      shows 512 boxes and `… (99488 more)`, and the page scrolls without
      stalling. `pair` shows `a` and `b`. Failure looks like the page hanging
      as it opens, or an empty box with nothing in it.

## 26. A difference is drawn diverging about 0, a direction in a colormap that wraps (#1972)

That the range is ±max|value| with 0 at the middle color, that 0° and 360°
(and 0.1° and 359.9°) get neighboring colors, and that a picked colormap or
range wins, are held by `crates/fieldglass/tests/palette_defaults.rs` and
`extension/src/test/suite/palette-defaults.test.ts` on these fixtures. What
no test sees is whether the maps read well.

**`F: crates/fieldglass/tests/fixtures/palette_defaults.grib2`** (message 0
a 10 m wind direction circling a low at 50°N 180°E; messages 1 and 2 two 2 m
temperatures whose difference 1 − 2 runs from −3 to 8 K; messages 3 and 4 a
spread and a standard deviation of the direction, message 5 its mean,
message 6 its change over 6 hours, message 7 the probability it is above
180).

- [ ] **priority. The difference has a neutral middle.** Draw message 1,
      turn on Compare with A − B and Field B message 2. The picker reads
      Balance with "Balance (diverging, centered on 0: difference)" beside
      it, the color bar runs from −8 to 8, and the cells with no change are
      the pale middle of the bar, with the bump that warmed in red and the one
      that cooled in blue. Failure looks like viridis, or a bar from −3 to 8 whose
      middle is not 0.
- [ ] **Compare off goes back.** Turn Compare off. The temperature is drawn
      in Viridis over its own range, and the note is gone.
- [ ] **priority. The direction has no seam.** Draw message 0. The picker
      reads Phase with "Phase (cyclic: direction)", the bar runs from 0 to
      360, and the colors turn smoothly all the way round the low. Failure
      looks like a hard line where the wind turns through north, as viridis
      draws one.
- [ ] **A pick is kept.** Pick Plasma: the map is redrawn in Plasma and the
      note goes. Reload the window: the panel comes back in Plasma.
- [ ] **A spread of a direction is not drawn as one.** Draw message 3. The
      picker reads Viridis with no note, over about 5 to 60. Message 4 the
      same, message 6 the same over about -55 to 55, and message 7 over 0
      to 100. Message 5, the mean, reads Phase. Failure looks like Phase on
      message 3, 4, 6 or 7.

**`F: crates/fieldglass/tests/fixtures/palette_wind_from_direction.nc`**

- [ ] **priority. A direction from -180 to 180 has no seam either.** Draw
      `cdir`. The picker reads Phase and the bar runs from -180 to 180, and
      the colors turn smoothly round the low with no flat patch where the
      bearings are negative. Failure looks like a bar from 0 to 360 with
      half the map in one color.
- [ ] **A long name is enough.** Draw `mwd`. The picker reads Phase over 0
      to 360.
- [ ] **Cell methods are read.** Draw `wdir_sd`, named as `wdir` is but
      with `cell_methods = "time: standard_deviation"`. The picker reads
      Viridis with no note, over about 5 to 60. Failure looks like Phase.

---

## 27. The probe readout says how its value was obtained (#1973)

The second line's text for every case is held by
`extension/src/test/suite/probe-provenance.test.ts`, and the facts behind it
by `crates/fieldglass/tests/probe_provenance.rs`. What no test sees is how the
two lines read on the page.

**`F: crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2`,
`spectral_simple_t383.grib2`, `spectral_simple_t63.grib2` and
`healpix_n4_ring.grib2`.**

- [ ] **Each readout has a second line.** Click a point on each map. Under
      the value, a line reads `nearest cell (i=…, j=…) · decoded`, then
      `· synthesized at T359 of T383` (with the first line still ending
      `… at full detail (T383)`), then `· synthesized at full detail (T63)`,
      then `· resampled from HEALPix pixels`. The cell named is the one on
      the first line's `grid i,j`. Failure looks like one line, a line cut
      off or overlapping the controls below, or the plots jumping down on
      the first click.
- [ ] **Off the grid.** Open `eta_lambert_msg0.grib2`, draw it on the
      equirectangular projection and click a corner outside the Lambert
      grid: the line reads `outside the grid (no data)`.

**`S: samples/mirs_swath.nc`.**

- [ ] **A masked cell and a Compare map.** Click a point off the swath: the
      line ends `· masked (no data)`. Turn Compare on with `TPW` against
      `SIce` and click along the swath until the map is blank at a point
      where one field has a value: the line names the side with no value,
      `A decoded · B masked (no data)` or the other way round. Where both
      have values it reads `A decoded · B decoded`. Failure looks like a
      blank map point whose line says both sides are decoded.

---

## 28. Copy View, Save View, Open View and the PNG footer (#1528)

That a saved view reopens with the same picture, that the clipboard holds
the view, and that a PNG reads back to it are checked by
`view-file.test.ts` in a real webview. What no test judges is the buttons'
place, the messages' wording, and whether the footer reads well.

**`F: crates/fieldglass/tests/fixtures/gfs_0p25_rh_2mb.grib2`**
(open a message in a render panel).

- [ ] **Copy View as JSON.** Set a colormap, Reverse, Flip Y and a manual
      range, then press Copy View as JSON beside Export PNG. Paste into a
      new untitled file: it is indented JSON with `"version": 2`, the file
      under `source`, the message under `selection` with its `identity`, and
      `"orientation": "flipped"`. The status line says the view was copied.
      Failure looks like nothing on the clipboard, or `flipY` in the text.
- [ ] **Save View… and Open View….** Press Save View…; the dialog offers
      the PNG's name ending `.fgview.json` in the file's folder. Save it.
      Close the panel and the editor. Right-click the `.fgview.json` in the
      Explorer and choose Open View…. A panel opens on the same message with
      the same picture and the same controls. Run Fieldglass: Open View… from
      the Command Palette too, and pick the file. Failure looks like a panel
      on another message, a control back at its default, or an error.
- [ ] **A moved folder.** Move the folder holding the file and the view, and
      open the view again: it still finds the file. Failure looks like
      "could not be read".
- [ ] **A view from elsewhere is refused in words.** Edit the saved view's
      `source.uri` to `file://server/share/x.grib2` and open it: an error
      names the host and nothing opens. Change `version` to `3`: the error
      says a newer Fieldglass wrote it.
- [ ] **The PNG footer.** Export PNG… and open the PNG. Under the map, one
      gray line names the file, the parameter, the level and time, the
      colormap (with "reversed" when set) and `Fieldglass` with this
      version. Nothing overlaps the color bar. Then run Open View… and pick
      the PNG: it opens the same view. Export once more to a folder beside
      the file's (`../exports/`) and open that PNG too: it still finds the
      file. Failure looks like a cut-off footer, "carries no Fieldglass
      view", or "could not be read".

---

## 29. Wind arrows over a temperature map (#1048)

That the arrows are the picked pair's and not the map's, that a pair on
another grid is refused, that the pair survives the panel being written
again, and that NetCDF and Zarr panels take two variables at the slice drawn,
are held by `extension/src/test/suite/vector-any-pair.test.ts` on files it
builds. What no test sees is whether the map reads well with both on it.

**`B: samples/0.6.0/gfs_t_wind.grib2`**: the GFS 2 m temperature put in
front of `gfs_wind.grib2`, on the same 0.25° grid:

```sh
cd samples/0.6.0
D=$(date -u -d yesterday +%Y%m%d)
curl -fsSL -o gfs_t2m.grib2 "https://nomads.ncep.noaa.gov/cgi-bin/filter_gfs_0p25.pl?dir=/gfs.${D}/00/atmos&file=gfs.t00z.pgrb2.0p25.f000&var_TMP=on&lev_2_m_above_ground=on"
cat gfs_t2m.grib2 gfs_wind.grib2 > gfs_t_wind.grib2
```

- [ ] **priority. Temperature colors with wind arrows.** Draw message 0,
      the TMP. The Vectors row reads U component UGRD and V component VGRD
      before anything is touched. Tick Arrows. The map stays the
      temperature, its color bar in K, and the arrows follow the 10 m wind:
      round the lows, along the trade winds. The arrow key reads m s⁻¹, not
      K. Failure looks like arrows that follow the temperature's pattern,
      or a key in K.
- [ ] **Picking the temperature as U is allowed.** Pick TMP as U. Arrows
      still draw, with the note that TMP and VGRD aren't a u/v pair. Put U
      back on UGRD and the note goes.
- [ ] **The pair stays on a reload.** With U on UGRD and Arrows ticked, run
      Developer: Reload Window. The panel comes back with the same U, V and
      arrows.
- [ ] **A pair on another grid is refused.** Make a file with the
      temperature and a pair from another grid:
      `cat gfs_t2m.grib2 ../../crates/fieldglass-grib2/tests/fixtures/rap_multi_field_uv_925mb.grib2 > mixed_1048.grib2`.
      Open it, draw the TMP and tick Arrows: the row starts on the RAP pair,
      messages 1 and 2. The Vectors row says `Vectors: the two fields are on different
      grids and cannot be combined: their raster shape differs (A: …,
      B: …)`, and no arrows draw.

**`B: samples/0.6.0/wind_1048.nc`, `wind_1048.zarr`**: the samples have
no wind on a NetCDF or Zarr grid, so this step builds a small file and its
Zarr copy:

```sh
python3 -c "
import numpy as np, xarray as xr
t = np.arange(2); lat = np.linspace(-80, 80, 33); lon = np.arange(0, 360, 5.0)
y, x = np.meshgrid(lat, lon, indexing='ij')
u = np.stack([10 * np.cos(np.radians(y)), -10 * np.cos(np.radians(y))])
v = np.stack([5 * np.sin(np.radians(x))] * 2)
ds = xr.Dataset({
  't2m': (('time', 'lat', 'lon'), np.stack([300 - 0.5 * abs(y)] * 2), {'standard_name': 'air_temperature', 'units': 'K'}),
  'u10': (('time', 'lat', 'lon'), u, {'standard_name': 'eastward_wind', 'units': 'm s-1'}),
  'v10': (('time', 'lat', 'lon'), v, {'standard_name': 'northward_wind', 'units': 'm s-1'}),
}, coords={'time': t, 'lat': ('lat', lat, {'units': 'degrees_north'}), 'lon': ('lon', lon, {'units': 'degrees_east'})})
ds.to_netcdf('wind_1048.nc'); ds.to_zarr('wind_1048.zarr', zarr_format=2, mode='w')
"
```

- [ ] **NetCDF: arrows from two variables.** Open `wind_1048.nc` and draw
      `t2m`. The Vectors row reads U component u10 and V component v10.
      Tick Arrows: the arrows blow east at time 0 over the temperature
      colors. Step time to 1: they turn to blow west.
- [ ] **Zarr: the same.** Open `wind_1048.zarr` with Open Zarr Store, draw
      `t2m`, and repeat the step above.
- [ ] **A saved view keeps the pair.** On `gfs_t_wind.grib2` with the
      temperature drawn, pick UGRD as V and VGRD as U, tick Arrows, then
      Save View… beside the file and close the panel. Fieldglass: Open
      View… on the saved file draws the temperature with the same arrows,
      and the row reads VGRD as U and UGRD as V. Do the same on
      `wind_1048.nc` with v10 as U and u10 as V.

---

## 30. The pages follow the color theme: controls, focus, icons, motion, map colors (#1056)

`extension/src/test/suite/theme-complete.test.ts` holds the computed colors
of a select, a checkbox, a radio button, a slider and a color picker to the
theme's in Light Modern, Dark Modern, High Contrast and High Contrast Light,
the focus ring on each, the codicon font loading with no CSP violation, the
busy bar and playback under `workbench.reduceMotion`, and a customized
graticule color drawn on the map. What no test sees is how it looks: an open
select's list, the check marks, the slider, and the icons.

**`F: extension/src/test/fixtures/ersst_v5_187001_cdf1.nc` and
`crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2`.**

- [ ] **Every control in four themes.** Open the NetCDF file and open each
      section of the drawer. Switch through Light Modern, Dark Modern, High
      Contrast and High Contrast Light (Preferences: Color Theme). In each,
      open the Projection select: the list is drawn in the theme's colors,
      not white on a dark theme or black on a light one. The checkboxes and
      radio buttons are boxes and circles in the theme's input colors, with a
      tick or dot when on; the color pickers are framed like the number
      boxes. Failure looks like a white select or a browser-gray checkbox in
      Dark Modern or High Contrast, or a tick you cannot see.
- [ ] **Focus ring.** Press Tab through the drawer: every select, checkbox,
      radio button, color picker and button shows a 2px ring in the theme's
      focus color when it has the focus. In High Contrast, a control under
      the pointer has a dashed outline. Failure looks like a control that
      takes the focus with no ring.
- [ ] **Icons.** The Controls button ends in a chevron, the Contents button
      in the editor starts with one, and the zoom buttons are magnifiers with
      `+` and `-`. Narrow the panel until the drawer moves under the map: the
      chevron turns to point down. Failure looks like an empty box or a
      missing glyph, which would mean the font did not load.
- [ ] **Reduced motion.** On `B: samples/0.6.0/ncep_air_daily_2024.nc`,
      `air`, press play, then set `workbench.reduceMotion` to `on`: playback
      pauses. Press play again: it plays. Change the colormap while it
      draws: the busy bar over the map is a still bar, not a moving one.
      Failure looks like playback running on when the setting comes on, or a
      bar that still slides.
- [ ] **Map colors from the theme.** Open the GRIB2 file, tick Coastlines and
      Graticule, then add `"workbench.colorCustomizations":
      { "fieldglass.mapGraticule": "#ff00ff", "fieldglass.mapCoastlines":
      "#00ff00" }` to the user settings: the lines turn magenta and green,
      and their color pickers follow. Pick a color in the panel: it stays
      when the theme changes. Export PNG: the lines in the PNG are the
      colors on screen, and the title and color bar labels are dark on white
      as before. Remove the setting: the lines go back to the theme's
      foreground.

## 31. A control unavailable for now says why (#1058)

`extension/src/test/suite/disabled-reasons.test.ts` holds each disabled
control's tooltip, its label's tooltip and the text its `aria-describedby`
names to the reason, and the reason to the state as the range changes. What
no test sees is the tooltip appearing under the pointer, and a screen reader
reading the reason.

**`F: extension/src/test/fixtures/ersst_v5_187001_cdf1.nc`, `sst`.** Sea ice
is below 0 °C, and `time` and `lev` hold one slice each.

- [ ] **Log₁₀ names the minimum.** Hover Log₁₀ in the Color section: it is
      grayed out and the tooltip reads `Log scale needs all values > 0;
      current min −1.800`. Set Color Range to Manual with a minimum of 1:
      Log₁₀ can be ticked and the tooltip is gone. Type `-3.2`: it is grayed
      out again, reading `… manual min −3.2`. Failure looks like a gray box
      with no tooltip, or a tooltip that keeps an old value.
- [ ] **One-slice steppers.** Hover the `time` stepper: `Nothing to step:
      time has only one slice`.
- [ ] **Screen reader.** A disabled control is not in the Tab order, so
      reach Log₁₀ while it is grayed out with the reader's own cursor: NVDA
      (Windows) browse mode, Orca (Linux) caret navigation, or VoiceOver
      (macOS) VO+arrow keys. The reader says the reason after the control's
      name. Failure looks like the name alone. A disabled control is not a
      Tab stop, so the keyboard alone does not reach the reason yet.

**`F: crates/fieldglass/tests/fixtures/nbm_core_co_apcp.grib2`**, slow to draw in Mollweide.

- [ ] **Cancel.** Pick Mollweide and press Cancel while the busy line is up:
      the line reads `Canceling…` and the grayed-out Cancel's tooltip reads
      `Canceling: waiting for the drawing to stop` until the line goes.

## 32. The header says where the field comes from, in plain words (#1057)

`extension/src/test/suite/panel-breadcrumb.test.ts` holds the badge, the
breadcrumb, the tab, the caption and the "Not available" reasons on a NetCDF
file, a satellite-view NetCDF file, a Zarr store, a store whose root is an
array, and a GRIB1 and a GRIB2 file. `extension/src/test/unit/grid-names.test.ts`
holds every grid type the readers report to a display name. What no test sees
is how the header looks and reads in a theme, and when the panel is narrow.

**`B: samples/0.6.0/ncep_air_daily_2024.nc`, `air`.**

- [ ] **Breadcrumb.** Above the heading: a small `NetCDF` badge in the
      theme's badge colors, then `ncep_air_daily_2024.nc › air › time
      2024-01-01`. Step time: the time crumb follows. Failure looks like a
      `·` line under the heading starting with the file name, the word
      `message` anywhere on the page, or a badge that is hard to read in
      Light, Dark or High Contrast.
- [ ] **Narrow.** Make the panel narrow: the breadcrumb is cut short with
      `…` on one line, never wrapped, and hovering it shows the whole trail.
- [ ] **Caption.** The caption under the heading reads `lat/lon 144×73 → …`,
      with no `latlon` or `source:`.
- [ ] **PNG.** Export PNG…: the picture's line under the title still reads
      `ncep_air_daily_2024.nc · time 2024-01-01`, as before.

**`F: extension/src/test/fixtures/ersst_v5_187001_cdf1.nc`, `sst`.**

- [ ] **A level crumb.** The breadcrumb names the held time and then the
      held `lev`, each as its own crumb after `sst`.

**`F: crates/fieldglass-netcdf/tests/fixtures/goes_geostationary.nc`, `Rad`.**

- [ ] **Satellite view.** The caption reads `satellite view 6×6 → satellite
      view (no reprojection)`, and the "Not available for this grid" line,
      opened, ends `not yet supported for satellite view grids.` Export
      CSV…: the prompt reads `CSV layout. The long layout is not yet
      supported for satellite view grids.` Failure looks like `space_view`
      or `satellite-view` anywhere, or two different sentences.

**`F: crates/fieldglass-zarr/tests/fixtures/v3_crc32c_zstd`** (Open Zarr Store… on the folder).

- [ ] **Root array.** The badge reads `Zarr`, the breadcrumb
      `v3_crc32c_zstd › v3_crc32c_zstd`, the heading and the Variable picker
      name `v3_crc32c_zstd`, and nothing reads `Variable 0`.

**`S: samples/gfs.grib2`.**

- [ ] **GRIB.** The badge reads `GRIB2`, the breadcrumb `gfs.grib2 ›
      message N › <level> › <reference time> › <forecast>`, and the heading
      names the field, `<parameter> · <level> (<units>)`. The message list's
      Grid column and a message's Details read `lat/lon`.

## 33. The color bar is an axis (#1064)

`extension/src/test/suite/colorbar.test.ts` checks, through the real panel,
that the ticks are round values that keep apart at 420 and 1200 px, that the
triangles and the No data swatch appear only when they should, the log₁₀ and
diverging ticks, the words a screen reader reads, and that the exported PNG's
bar has the same ticks, units, name and colors as the screen's. What no test
judges is whether the bar looks right: crisp, in the theme's colors, the
caption readable.

**`F: extension/src/test/fixtures/regular_latlon_surface.grib2`**, a
temperature from 270.5 to 311.1 K with every cell present.

- [ ] **priority. Ticks and caption.** Open message 0. The bar runs from
      `311.1` at the top to `270.5` at the bottom with `300.0`, `290.0` and
      `280.0` between, each beside a short tick mark. Up the bar's right side
      reads `K · Viridis`, the units brighter than the name. Narrow the panel
      to about 420 px: labels drop rather than overlap, and `311.1` stays.
      Switch between a light and a dark theme: the labels and frame follow.
      Failure looks like labels on top of each other, a blurry bar, or text
      in the old theme's color.
- [ ] **priority. Triangles only past a clipped end.** Set Color Range to
      Manual, 280 to 300. A triangle in the top color sits above the ramp and
      one in the bottom color below it. Set 260 to 320: both go. Set 260 to
      300: only the top one. The map and heading do not move as they come
      and go. Failure looks like a triangle on the automatic range.
- [ ] **No swatch.** Nothing under the bar, also in Mollweide, where the
      corners off the map are not cells with no value.
- [ ] **priority. Screen and PNG side by side.** Export at 280 to 300 and
      open the PNG next to the panel at the same zoom. Read down both bars:
      the same tick values in the same order, each at the same fraction of
      the ramp, the same triangles, the same caption words, and the same
      colors along the ramp. The PNG's text is dark on white. Failure looks
      like a tick on one bar and not the other, or a ramp whose colors shift
      between them.
- [ ] **priority. Contrast (WCAG 1.4.11).** In a dark and in a light theme,
      zoom the screenshot until a tick mark and the bar's frame are several
      pixels wide and pick their colors. Against the panel's background each
      is at least 3:1, and the tick labels at least 4.5:1 (any contrast
      checker). The same in the PNG, against white. Failure looks like a
      frame or tick that fades into the background.

**`F: crates/fieldglass-netcdf/tests/fixtures/ersst_v5_187001_cdf1.nc`,
`sst`**, land masked.

- [ ] **priority. The No data swatch.** Under the bar is a hatched box filled
      with the map's background, labeled `No data`, the same color as the
      land. The caption reads `degree_C · Viridis`. Export a PNG in
      equirectangular: the swatch is there too. Failure looks like a swatch
      in a different color from the land, or none.
- [ ] **The swatch follows the window.** In equirectangular, set Manual
      bounds to latitude −30 to −10 and longitude −150 to −120, open South
      Pacific: no swatch. Set 0 to 20 and 10 to 30, over Africa: the swatch
      is back. Failure looks like a swatch over a map with no land.
- [ ] **No data or ≤ 0.** Clear the bounds, set a Manual color range of 1
      to 30 and tick Log₁₀. The swatch reads `No data or ≤ 0`, as the sea
      ice near −1.8 has no logarithm. Untick Log₁₀: it reads `No data`
      again. Failure looks like `No data` under log₁₀ here.

A bar shorter than about 34 px on screen leaves the swatch out, as there is
no room for it under the ramp, while an exported PNG, whose column is at
least 58 px tall, always draws it. That is the one place the screen's bar and
the PNG's differ.

**`F: crates/fieldglass-netcdf/tests/fixtures/hdf5_szip2_h5repack.h5`,
`dset_szip`**, whole numbers from 0 to 799 (§9).

- [ ] **Whole-number ticks.** Every label on the bar is a whole number,
      such as `0`, `200`, `400`, `600`, `799`, with no decimals. Narrow the
      panel: still none. Failure looks like `199.5` or `0.2`.

**`F: extension/src/test/fixtures/cmc_wind_300_2010052400_p012.grib`**, a
wind speed from 0.21 to 75.2.

- [ ] **Log₁₀.** Tick Log₁₀. The ticks between the ends are 1, 2 and 5 times
      a power of ten (`50.00`, `20.00`, `10.00`, `5.000` and so on), spaced
      evenly per decade, and the caption ends `(log₁₀)`.

**`F: crates/fieldglass/tests/fixtures/palette_defaults.grib2`.**

- [ ] **Diverging.** Draw message 1 with Compare A − B and Field B message 2.
      `0.000` is a tick halfway up, and the caption reads
      `K · Balance (diverging, centered on 0: difference)`.
- [ ] **Contours only.** Turn on Contours and tick Only: the contour key
      stands where the bar was. Untick it: the bar comes back.
- [ ] **Screen reader.** With NVDA, Orca or VoiceOver, move into the bar: it
      is a group named Color bar, and reads the caption and the tick values
      top to bottom, and the triangles' meaning when shown.

---

## 33. A saved view names coastlines and arrows as the theme does (#2149)

`view-file.test.ts` opens a panel on the state a 0.6.2 page saved and
holds it to its coastlines and arrows, and
`view-record.test.ts` maps the page's `coastline` and `vectors` to the
view's `coastlines` and `arrows` and back. `tests/view_spec.rs` and the
conformance suite hold each new refusal. 0.6.2 registered no serializer for
its render panels, so a real 0.6.2 panel does not come back after a restart
for an upgrade to be checked by hand.

**`B: samples/0.6.0/gfs_t_wind.grib2`** (TMP, then UGRD and VGRD at 10 m).

- [ ] **The view's keys are the theme's.** Draw message 0 (TMP), tick
      Coastlines, pick a red coastline color, and tick Arrows. Press Copy
      View as JSON and paste it: `overlays.layers` holds `coastlines` with
      `"color": "#ff0000"`, and `overlays` holds `arrows` with `"on": true`.
      Save View…, close the panel and Open View… on the file: Coastlines is
      ticked in red and the arrows are drawn. Failure looks like
      `coastline` or `vectors` in the text, or a reopened panel without its
      coastlines or arrows.

**`F: crates/fieldglass/tests/fixtures/gfs_0p25_rh_2mb.grib2`.**

- [ ] **A damaged view says which key.** Save View… on its message, then
      edit the file: set `selection.identity.parameterCategory` to `"1"`
      (with the quotes) and run Open View… on it. The error names
      `selection.identity.parameterCategory`, says it holds the text "1"
      where a whole number is wanted, and nothing opens. Put it back, set
      `camera` to `{"mode": "manual", "latMin": 60, "latMax": -10,
      "lonMin": 0, "lonMax": 20}` and open it again: the error names
      `camera.latMin`. Failure looks like a panel that opens, or an error
      that names no key or says `expected u8`.
- [ ] **A hand-edited window needs all four edges, and may cross the date
      line (#2791).** In the same saved view, set `projection.target` to
      `"equirectangular"` and `camera` to `{"mode": "manual", "latMin":
      -30, "latMax": 30, "lonMin": 170, "lonMax": null}`, and open it: the
      error says `camera.lonMax is missing` and that a manual window needs
      all four edges, and nothing opens. Set `lonMax` to `-170` and open it
      again: a panel opens with Bounds on Manual and the map drawn from
      170°E across the date line to 170°W, the same map as with `lonMax`
      set to `190`. Failure looks like a panel that opens on the grid's own
      window for the first, or an error for the second.
- [ ] **A mistyped Bounds box still saves.** Draw the message, pick
      Manual under Bounds and type a south edge of 60 and a north edge of
      -10. The map shows the grid's own window. Copy View as JSON works,
      and its `camera` says `"mode": "auto"` with the edges typed. Failure
      looks like an error from Copy View or Save View….

## 34. An ICON field whose grid isn't open says which grid it needs (#1987)

`extension/src/test/suite/icon-grid-files.test.ts` holds, through the real
editor, the page's words, the files found beside the field, files that
disagree, a choice remembered and forgotten, and the Forget command, with the
dialogs stubbed. The session's side is held by
`crates/fieldglass/tests/unstructured_attach.rs` and the conformance suite's
`attach_grid` cases. What no test sees is the real file dialog, the real pick
list, the note's look in a theme, and a window really reloaded.

Copy the three ICON fixtures in `crates/fieldglass-grib2/tests/fixtures/` out
first: **`F: icon_d2_t_2m.grib2`** alone in an empty folder `A`, and
`icon_d2_clat.grib2` and `icon_d2_clon.grib2` in another folder `B`.

- [ ] **priority** **It says which grid, and where DWD publishes it.** Run
      *Fieldglass: Forget Remembered Grid Files* first. Open `A/icon_d2_t_2m.grib2`.
      Above the table: "A field in this file is on grid 47 (ICON-D2)…", the
      two `https://opendata.dwd.de/weather/nwp/v1/m/icon-d2/p/` folders as
      text, not links, and a Choose Grid File… button. The row reads "Render
      not available: the cell positions of grid 47 (ICON-D2) are in its CLAT
      and CLON files, which aren't open. Run Fieldglass: Choose Grid File… to
      choose them, or the grid's NetCDF file, which holds them too." Failure looks like `grid_unresolved`,
      a UUID, or a link anywhere on the page.
- [ ] **priority** **Choose Grid File… draws it.** Press the button. The file
      dialog opens in `A`. Go to `B`, select both files and confirm: the
      editor becomes the map of the temperature over Germany, as in section 17.
- [ ] **Remembered across a reload.** Close the editor and run *Developer:
      Reload Window*, then open `A/icon_d2_t_2m.grib2` again: it opens drawn,
      with no dialog. Run *Fieldglass: Forget Remembered Grid Files*: it says
      it forgot the files of 1 grid. Close and open the file again: the note
      and the button are back.
- [ ] **Found beside it.** Copy the two files from `B` into `A`, and open
      `A/icon_d2_t_2m.grib2`: it opens drawn, with nothing asked.
- [ ] **Files that disagree are asked about.** In `A`, add a copy of
      `icon_d2_clat.grib2` named `clat_changed.grib2` whose latitudes are
      shifted about 0.02°: `cp icon_d2_clat.grib2 clat_changed.grib2 &&
      printf '\x3d' | dd of=clat_changed.grib2 bs=1 seek=146 conv=notrunc`
      (the reference value in its section 5). Open the field again: it is not
      drawn, and the note names the files in the folder that hold coordinates
      and says some of them disagree. Choose Grid File… offers them in a pick
      list with Browse…; pick `icon_d2_clat.grib2` and `icon_d2_clon.grib2`:
      it draws.
- [ ] **Command Palette.** With the field's editor active and its grid not
      open, *Fieldglass: Choose Grid File…* opens the same dialog. With any
      other editor active, it says what it is for.

---

## 35. A command, menu entry and setting for every map action (#1062)

`extension/src/test/suite/commands.test.ts` holds, through the real editor,
every command against the panel's buttons, each refusal, the three PNG
backgrounds read back from the file, the clipboard, the settings on a new map,
and Manage Color Tables with the dialogs stubbed. What no test sees is the
real Command Palette, the menus and icons as drawn, a keybinding pressed, the
pasted image in another program, and how the white and transparent PNGs look.

**`F: crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2`.**

- [ ] **The palette offers the map commands only on a map.** With the file
      open in Fieldglass, type *Fieldglass* in the Command Palette: Render
      Variable…, Export…, Export Image…, Reset View, Zoom In and the rest are
      listed. With a text file active, they are not. Failure looks like a map
      command listed on a text file, or missing on the map.
- [ ] **Title bar, and no shortcut.** The editor's title bar shows an export
      icon and a compare icon. The export icon opens one list of five
      exports. Export… has no default shortcut: in Keyboard Shortcuts,
      "Fieldglass: Export…" has no keybinding until you add one.
- [ ] **priority** **Export Image… on each background.** Run it three times,
      picking Theme, White and Transparent, in a dark theme. Open each PNG in
      an image viewer that shows transparency. Theme looks as before. White is
      white throughout, with the title, key and color bar labels readable.
      Transparent shows the viewer's checkerboard round the map, and the text
      reads on both a dark and a light checker. Failure looks like dark text
      lost on a transparent dark background, or a theme-colored box on White.
- [ ] **Copy Image to Clipboard.** Run it, then paste into an image editor or
      a chat: the PNG Export Image would save appears.
- [ ] **Copy Value at Probe.** Before clicking the map, it says to click a
      point first. Click a point, run it, and paste into a text editor: the
      readout line, with ordinary spaces.
- [ ] **A control that isn't there says why.** Run *Play or Pause Animation*:
      a notification says this panel has no animation, and the map is unchanged.

**`F: extension/src/test/fixtures/ersst_v5_187001_cdf1.nc`.**

- [ ] **Render Variable… and Compare With….** Run *Compare With…* before a
      variable is drawn: it asks to pick one first. Run *Render Variable…* and
      pick `sst`: it draws. Run *Compare With…*: the drawer opens on Compare,
      with the focus on its first control.

**Settings.** Set `fieldglass.projection.default` to `robinson`,
`fieldglass.overlays.coastlines` to on, and `fieldglass.colormap.default` to
`plasma` in the Settings editor.

- [ ] **A new map starts on them.** Open the GRIB file above again: Robinson,
      coastlines on, Plasma in the Colormap menu. A map already open is
      unchanged. Set them back afterwards.
- [ ] **A value it doesn't take.** In `settings.json`, set
      `"fieldglass.projection.default": "lambert"` and open a map: one warning
      names the value and says Source is used. It does not repeat on the next map.

**Explorer.** In a workspace holding the GRIB and NetCDF fixtures, an `.h5`
file (`extension/src/test/fixtures/hdf5_scale_offset_listing.h5`), a GeoTIFF
and a Zarr store folder whose name does not end in `.zarr`:

- [ ] **Open in Fieldglass** shows on the right-click menu of each file, and
      opens it. **Open Zarr Store** shows on the store folder, and on no other
      folder: not on the groups and arrays inside the store. Double-clicking the `.h5` file opens your default HDF5 viewer, or
      the text editor if you have none, not Fieldglass.
- [ ] **Manage Color Tables….** Import a `.cpt` with *Import Color Table…*,
      then run *Manage Color Tables…*, pick it and confirm Delete: it leaves the
      Colormap menu of an open map.

---

## 36. Compare With… another open map, side by side or as a difference (#1070)

`extension/src/test/suite/compare-maps.test.ts` holds, through the real
command and pages, a difference across two files read at three cells against
both files' own values, its Balance colors, a mismatched grid refused with its
reason, and a projection, a zoom and a click passed between two maps side by
side. What no test sees is the two maps laid out beside each other, how the
quick picks read, and how it feels to pan one map and watch the other follow.

**`F: extension/src/test/fixtures/ersst_v5_187001_cdf1.nc`**, and a copy of
it saved as `ersst-copy.nc` in the same folder, and
**`F: crates/fieldglass-grib2/tests/fixtures/regular_latlon_surface.grib2`**.

- [ ] **The list names each open map.** Open the ERSST file and draw `sst`.
      Open the copy and draw `ssta`. Open the GRIB file. Back on the first
      map, run *Compare With…*: the list offers *Another Field of This File…*,
      then `ersst-copy.nc` with `ssta` and *On the same grid*, then the GRIB
      file with a reason that starts *The two fields are on different grids*.
      Failure looks like the GRIB map offered as on the same grid, or a map
      missing from the list.
- [ ] **A map on another grid is refused.** Pick the GRIB map, then
      *Difference*: a notification says it can't be compared and why, and the
      map is unchanged.
- [ ] **priority** **Difference.** Run it again and pick `ersst-copy.nc`, then
      *Difference (A − B)*: the map redraws in Balance, centered on 0, and the
      status line names the copy. Click a point: the readout is the `sst` value
      there minus the `ssta` value, which you can check by clicking the same
      point on the copy. Draw `sst` on the copy: the first map redraws as
      exactly 0 on every sea cell, and a click reads 0. Close the copy: the
      first map shows `sst` alone again, with a notification saying why.
- [ ] **priority** **Side by side.** Open the copy again and draw `ssta`. On
      the first map run *Compare With…*, pick the copy, then *Side by Side*:
      the copy opens beside it, and the focus stays on the first map. Pick
      Equirectangular on one map, zoom with the wheel and drag to pan: the
      other follows each time, to the same window. Click a point on either map:
      both readouts show the same grid cell. Failure looks like the two windows
      drifting apart, or one map redrawing over and over.
- [ ] **No tab left behind (#2670).** With the two maps side by side, look at
      the first map's column: it has no tab for the copy, which is only in the
      column beside. Click each tab in the first column, then the copy's tab
      beside: the copy still shows its map. Failure looks like a second tab
      for the copy in the first column, or the column beside going blank
      after a click there.
- [ ] **A file open twice (#2723, #2732).** Open B and then A in one
      column, and B's file again in a second column with another file in
      front of it. Click A, run Compare With…, pick the first B and Side by
      Side. B's editor in the second column comes forward. Change the
      projection on A: that editor follows. Then, within five seconds, open
      B's file in a third column: no editor of B closes. Failure looks like
      the B on screen not following A, or an editor of B closing.
      Then the same with B's file open once, behind another file in the
      column beside A: after Side by Side, open B's file in a third column
      within five seconds, and B beside A stays open.
      Last, with **`F: crates/fieldglass-netcdf/tests/fixtures/cf_projected_mappings.nc`**
      (its variables sit on grids of their own) and a copy of it saved as
      `cf-copy.nc`: open `cf_projected_mappings.nc` and then `cf-copy.nc` in
      one column, and draw `lcc` on both. Open `cf_projected_mappings.nc`
      again in a second column and draw `polar` there (Compare With… on
      `cf-copy.nc` lists it with the reason it can't be compared). Click
      `cf-copy.nc`, run Side by Side and pick the first
      `cf_projected_mappings.nc`: no tab of it opens. Within five seconds,
      open `cf_projected_mappings.nc` in a third column: no editor of it
      closes, and Compare With… on `cf-copy.nc` still offers Stop Comparing
      (#2732). Failure looks like the first column's
      `cf_projected_mappings.nc` tab closing.
- [ ] **Both at once.** Zoom both maps with the wheel at the same moment: they
      settle on one window within a second or two, and stop redrawing. Failure
      looks like either map redrawing again and again.
- [ ] **Stop Comparing.** Run *Compare With…* and pick *Stop Comparing*: a
      zoom on one map no longer moves the other.
- [ ] **Hidden and shown.** Draw the difference again, click the copy's tab and
      then the first map's: the first map still draws the difference.


## 37. Keyboard only, and a screen reader (#1059)

`extension/src/test/suite/keyboard.test.ts` walks the Tab order of the
editor's map page, a slice panel and the file page, and holds that every stop
takes the focus, has a name and shows the 2px ring in the theme's focus color,
that nothing on screen answers only a pointer, that Enter on a row of the list
is left to the browser to press the button, that the status and readout lines
are announced, and the map's name and summary against a field whose extremes
are known. A script can't press Tab, so the walk is worked out from the
browser's rules. What no test sees is the real Tab key, the order feeling
right, and a screen reader saying it. Put the mouse out of reach for this
section. The probe, the wheel and drag zoom, and keys on the map are #1066's,
not this section's.

**`F: crates/fieldglass-grib1/tests/fixtures/ensemble_member_ecmwf.grib1`.**
31 messages.

- [ ] **Into the page.** Open the file with *Open With…*, *Fieldglass
      Viewer*, from the keyboard (Ctrl+P and the file name). Press Tab: the
      focus goes into the page, to *Contents*, with a ring around it. Keep
      pressing Tab: each row of the list, then each row's *Details*, then the
      controls on the right, each with a ring, never on nothing. Shift+Tab goes
      back the same way. Failure looks like a stop with no ring, a stop on
      something hidden, or the focus leaving the page.
- [ ] **A row draws.** On a row, press Enter: the field draws and the focus
      stays on the row. Space does the same on another row. Failure looks like
      nothing drawn, or the focus jumping to the top.
- [ ] **Every control, by keys.** In the drawer, open each section with Enter
      on its heading. Change the colormap with the arrow keys, tick Coastlines
      with Space, set Color Range to Manual with the arrow keys and type a
      minimum, pick Equirectangular and press *Zoom in* with Enter, then *Reset
      view*. Each takes effect. *Export PNG…* opens its save dialog from Enter.
      Failure looks like a control the focus skips, or one that needs a click.
- [ ] **Hide and show.** Enter on *Controls* hides the drawer and Enter again
      shows it; the same for *Contents*. The focus stays on the button.

**`F: extension/src/test/fixtures/ersst_v5_187001_cdf1.nc`, `sst`.**

- [ ] **The steppers.** Tab to the `time` slider and the number box after it:
      both have a ring. The number box is read as `time position`.
- [ ] **A table that scrolls.** Open `crates/fieldglass-grib2/tests/fixtures/bifourier_ellipse_ieee32.grib2`,
      which opens on its file page. Make the editor narrow until the table
      runs past its edge. Tab to the table: its box takes a ring, and the Left
      and Right keys scroll it. Widen the editor: the box is no longer a stop.

**Screen reader**: NVDA (Windows), Orca (Linux) or VoiceOver (macOS), on the
ERSST `sst` map.

- [ ] **priority** **The map is read.** Move the reader's cursor to the map
      (NVDA browse mode, Orca caret navigation, VO+arrow keys). It says it is
      an image, `Map of` and the field's heading, then `Minimum −1.8000
      degree_C at 1,787 grid points, the first at 76.00°S, 156.00°W. Mean
      13.547 degree_C, over 10,988 grid points weighted alike. Maximum 31.099
      degree_C at 16.00°S, 142.00°E.` Zoom in: it says the same. Failure looks
      like `canvas` or `graphic` with no name, or numbers that change with the
      zoom.
- [ ] **Status lines are spoken.** Pick Equirectangular: when the map is
      drawn, the reader says the new status line (its size and range) without
      being moved there, once. It never says *Rendering…*. Failure looks like
      silence until you go and read it, or the line said twice.
- [ ] **Not every frame.** Draw `air` from
      `B: samples/0.6.0/ncep_air_daily_2024.nc`, which has a time axis, and
      press Play: the reader says each frame's step, and not each frame's
      status line as well. Pause: it says the status line of the frame it
      stopped on, once. Failure looks like two announcements per frame.
- [ ] **The probe is read.** Click a point on the map (the one mouse step in
      this section): the reader says the readout, the value and its place,
      without being moved there. Failure looks like silence.
- [ ] **Names.** Tab through the drawer with the reader on: every control is
      read with a name, none as `edit` or `button` alone. Failure looks like a
      control read with no name.

**known** The probe, zoom with the wheel or a drag, and keys on the map
itself are mouse-only until #1066. A disabled control's reason is reached by
the reader's own cursor, not by Tab (section 31).


## 38. Get Started, the sample file, and a file Fieldglass can't read (#1069)

`extension/src/test/suite/onboarding.test.ts` holds the walkthrough's three
steps against the commands VS Code has registered, opens the sample with the
walkthrough's command, probes it and steps it a month on, and writes the page
for an unknown file, an empty file and a file opened while the reader fails.
What no test sees is the Welcome page itself: the pictures in each theme, the
buttons running beside the map, and the real Open With picker.

**`F: extension/samples/ersst_v5_2023_sst.nc`** (opened by the walkthrough),
and any text file renamed `notes.grib2`.

- [ ] **priority** **The walkthrough opens on install, with no notification.**
      Install the VSIX into a fresh profile with the window focused. VS Code
      opens *Get Started with Fieldglass* by itself, because its
      `workbench.welcomePage.walkthroughs.openOnInstall` setting is on by
      default, and no notification asks you to take a tour. Close it, then
      reopen it: run *Welcome: Open Walkthrough…* from the Command Palette and
      pick *Get Started with Fieldglass*. Either way it has three steps, *Open the sample file*, *Probe a value and step through
      time*, *Export the map*, each with one button.
- [ ] **priority** **Open Sample File.** Press it: the sample opens beside the
      walkthrough on its map, sea surface temperature for January 2023, with
      `sst` listed beside it. The step is ticked.
- [ ] **Step Forward.** Click the map: the readout gives a value in °C. Go
      back to the walkthrough and press the second step's *Step Forward*: the
      map comes to the front if it was hidden, moves to April, and the step is
      ticked. Do it once more with the window narrowed until the walkthrough
      and the map share one group. Failure looks like a notification that the
      command works on a map Fieldglass draws.
- [ ] **Export Map.** Press the third step's button: the Export list opens on
      the sample's map, and the step is ticked. If you bound a key to
      *Fieldglass: Export…*, the button's tip names it.
- [ ] **The pictures follow the theme.** Look at each step's picture in Dark
      Modern, Light Modern, and both high contrast themes: the frame, text and
      lists are drawn in the theme's colors, and nothing is unreadable. The
      map's own colors stay the same in every theme.
- [ ] **A file Fieldglass can't read.** Open `notes.grib2`: the page says
      Fieldglass doesn't recognize its format, gives *Detected format:
      Unknown* and its size, lists the formats Fieldglass reads, and shows its
      first bytes. Press *Open With…*: VS Code's own list of editors opens for
      the file. Pick *Text Editor*: the file opens as text.

---

## 39. A BUFR file: its reports and its stations on the map (#1998)

`extension/src/test/suite/bufr-page.test.ts` opens the DWD SYNOP and TEMP
files, the compressed SYNOP, the cyclone tracks and a truncated file in the
editor through the real addon. It reads back the list, a report's table, the
drawn stations, their colors, the hover and the click, the line under the
map and the keyboard paths. `src/test/unit/bufr-shared.test.ts` holds the
page's wording. What no test sees is how the page looks, and a real screen
reader.

**`F: crates/fieldglass-bufr/tests/fixtures/synop_compressed.bufr`**, one
compressed message of 13 SYNOP stations;
**`ecmwf_tc_tracks.bufr`**, 11 cyclone tracks; **`dwd_temp.bufr`**, a DWD
sounding; **`dwd_synop.bufr`**, DWD's SYNOP bulletin file, which starts with
WMO bulletin headings before its first `BUFR`.

- [ ] **priority** **It opens by double-click.** Open
      `synop_compressed.bufr` from the Explorer. It opens without *Open
      With*, on a page badged `BUFR` with *Message 0* and 13 subset buttons
      on the left, subset 0's report below the map, and the map drawing an
      element at 13 dots. Failure looks like VS Code's binary-file warning,
      or an `Unknown` page.
- [ ] **The table.** Press *Subset 5*. The table shows descriptor, name,
      value, unit and meaning, and a code figure such as station type shows
      its meaning. Open `dwd_temp.bufr`: the sounding's levels show as a
      replication row with numbered repetitions under it, indented.
- [ ] **A file with bulletin headings.** Open `dwd_synop.bufr` as it is,
      without cutting the headings off (#1998). It opens on the `BUFR` page
      with 7 messages, *Message 0* first, and no refusal. Failure looks like
      an `Unknown` page or VS Code's binary-file warning.
- [ ] **The map.** Pick *Temperature/air temperature (K) · 0 12 101 #1*.
      The dots sit over Germany and its neighbors with coastlines and
      borders drawn, colored over 269.85 K to 282.65 K on the color bar.
      Hover a dot: a tip names its message, subset and value. Click it: its
      report opens in the table. Switch to the Orthographic projection: the
      globe is turned to the stations.
- [ ] **Reports with no position.** Open `ecmwf_tc_tracks.bufr` and pick
      *Pressure reduced to mean sea level · 0 10 051 #1*. Two dots are drawn,
      and the line under the map says 9 reports have no position. A row
      whose unit is a Common Code table shows its figure and *(no table
      bundled)*.
- [ ] **Keyboard and screen reader.** With the keyboard alone, Tab reaches
      every control by name, the subset buttons walk with the arrow keys and
      open with Enter, and the table's rows walk with the arrow keys from the
      table's box. With a screen reader, the map reads as the count of
      stations and the minimum and maximum with their stations.
- [ ] **The themes.** Look at the page in Dark Modern, Light Modern and both
      high contrast themes: the coastlines and dot outlines are visible, and
      nothing is unreadable.

---

## 40. A WRF or projected grid stored south to north faces north up in the source view (#2222)

`crates/fieldglass/tests/source_view_row_order.rs` probes the top row of the
source view of every NetCDF, GeoTIFF and Zarr fixture, and checks that it
lands on the northern end row and that overlays agree. `wrf_row_order.rs`
places, draws and arrows a WRF domain stored with its rows turned over, which
no committed file is, against its own `XLAT` and `XLONG`. What neither can see
is the panel itself.

**`F: crates/fieldglass-netcdf/tests/fixtures/wrf_lambert.nc`**, a 6 x 5 WRF
Lambert domain over Texas whose first row is its southernmost (32.0° N, the
last row 33.1° N); **`cf_projected_mappings.nc`** (see section 7).

- [ ] **priority** **WRF faces north up.** Open `wrf_lambert.nc`, pick `T2`,
      and stay on the source view. Probe the top row: its latitude is about
      33.1° N, and the bottom row about 32.0° N. Switch to the
      equirectangular map and back: the picture is the same way up on both.
      Failure looks like the top row probing at 32.0° N, the field drawn
      upside down as in 0.6.2.
- [ ] **CF projected grids both ways round.** In `cf_projected_mappings.nc`,
      `lcc` (stored south to north) and `lcc_1sp` (north to south) both show
      their northern row at the top of the source view; probe the top and
      bottom rows to compare latitudes. Failure looks like `lcc` with its
      southern row on top.

---

## 41. A BUFR file with other bytes before its message opens (#2245)

`crates/fieldglass/tests/bulletin_leading_bytes.rs` opens both files below,
a FORTRAN-blocked NCEP file and GRIB files with the same leading bytes
through `Session::open` and `Session::open_source`, and holds the finding
that names the bytes skipped. The extension doesn't show findings yet, so
the only thing to see is that the file opens.

**`F: crates/fieldglass/tests/fixtures/goes16_nm.bufr`**, NESDIS GOES-16
winds with four octets between the heading and the message;
**`srals3_eumetsat.bufr`**, EUMETSAT altimetry under a heading whose day is
55.

- [ ] **GOES-16 opens.** Open `goes16_nm.bufr` from the Explorer. It opens
      on the `BUFR` page with *Message 0* of 461 subsets, and subset 0's
      report shows in the table. Failure looks like an `Unknown` page or VS
      Code's binary-file warning.
- [ ] **EUMETSAT opens, and says what it lacks.** Open
      `srals3_eumetsat.bufr`. It opens on the `BUFR` page with one message,
      refused for a local table Fieldglass doesn't have (center 254, local
      version 1). Failure looks like an `Unknown` page.

---

## 42. MeteoSwiss's ICON files are drawn, and DWD's edge fields name their own files (#2256, #2258)

`crates/fieldglass/tests/unstructured_centers.rs` places MeteoSwiss's ICON-CH2
constants through `Session`, probes the terrain height against eccodes at
Zurich, Lugano and Jungfraujoch, and pins the refusals on DWD's edge
midpoints (reference 3). `extension/src/test/suite/icon-placed.test.ts` and
`unrenderable.test.ts` hold the extension's listing, row reasons and page
note for both. What no test sees is the terrain drawn on a map and the note
read in a theme.

**`F: crates/fieldglass/tests/fixtures/icon_ch2_constants.grib2`**, four of
the 17 messages of MeteoSwiss's ICON-CH2 horizontal constants: the terrain
height, a field of zeros, CLON and CLAT, all on grid 2 (283,876 cells over
the Alps and around them). For the edge check, make **`F: ~/edges.grib2`**,
the ICON-D2 temperature with its reference number set to 3. From
`crates/fieldglass-grib2/tests/fixtures/`, run
`cp icon_d2_t_2m.grib2 ~/edges.grib2 && printf '\x03' | dd of=$HOME/edges.grib2 bs=1 seek=$((16+21+$(od -An -tu4 --endian=big -j37 -N4 icon_d2_t_2m.grib2)+18)) conv=notrunc`
(§3 starts after §0's 16 bytes, §1's 21 and §2's length; its octet 19 is the
reference). `grib_ls -p numberOfGridInReference ~/edges.grib2` reads 3.

- [ ] **priority** **The Alps are where they should be.** Open
      `icon_ch2_constants.grib2`. Every row has a Render button and nothing
      above the table asks for a grid. Render the terrain height (message 0):
      the Alps run across southern Switzerland, the Po valley is low to
      their south, and the field covers about 42° to 50.5° N and 1° W to
      18° E. Probe Zurich: about 419 m. Failure looks like a "which aren't
      open" note, or the terrain shifted or mirrored against the coastlines.
- [ ] **An edge field names its ELAT and ELON.** Open `edges.grib2`. Above
      the table: "A field in this file is on the edges of grid 47 (ICON-D2),
      whose positions are in two other files, its ELAT and ELON.", then DWD's
      `…/icon-d2/p/ELAT/` and `…/ELON/` folders as text. The row names ELAT
      and ELON too. Failure looks like CLAT, CLON or "NetCDF" anywhere in the
      note or the row.

---

## 43. The grouped list reads as the owner judged it (#2309, #2422, #2427, #2475, #2497, #2702)

`extension/src/test/suite/grib-groups.test.ts` holds the row names, the
Details' message number, the absent hint line, the disabled exports and the
sliders' boxes (three in at most 220 px, each slider under its name).
`crates/fieldglass/tests/message_groups.rs` holds the hPa labels and the
frame words. What no test judges is how the compact sliders look, which is
what the owner asked for.

For #2422, `slice-coordinates.test.ts` holds the steppers' count from 1, the
saved view's index and the hPa axis, `message_groups.rs` the `90–0 hPa above
ground` layers, and `grib-groups.test.ts` the heading.

For #2427, `message_groups.rs` holds every compact label, GRIB2 and GRIB1
(`0–0.1 m below ground`, `320 K isentropic`, `2 PVU`, `263 K isotherm`, the
threshold and parcel levels, and the fallback), and `grib-groups.test.ts` a
GFS soil-layer group's row, slider and heading in the real editor. No
committed sample holds a soil, isentropic or PV level, so there is no file
to check them on by eye; what no test judges is whether the wording reads
well, which the owner judges from the PR's before and after table.

For #2475, `message_groups.rs` holds the rest of the compact labels (GRIB2
cloud bases and tops, mixed layer depth, radius from the Sun and the ocean
difference levels; GRIB1 isobaric, height and sigma layers, sigma levels,
cm heights and NCEP's ocean levels), the 172 fallback, and GRIB1
`displayLevel` without trailing zeros (`2`, not `2.000`). No committed
sample holds any of these levels, so the owner judges the wording from the
PR's before and after table.

For #2497, `message_groups.rs` holds GRIB1's hm and dam levels in m (types
104, 106 and NCEP's 236): the labels, `displayLevel`, `displayLevelType`
and group numbers, a bound of 255, and a layer coded missing. No committed
sample holds one of these levels, so there is nothing to check by eye.

**`F: crates/fieldglass/tests/fixtures/gfs_1p00_groups.grib2`**, 37 GFS
messages: RH from 1 hPa up to 0.04 hPa over four forecasts and two runs,
and TMP at 2 m in one message.

- [ ] **Compact sliders.** Open the file and click the *Relative humidity ·
      Isobaric surface (hPa)* row. The Data section has three sliders, Run,
      Forecast and Level, each with its name and value on one line and the
      slider across the line under it, the three about 120 px tall in all.
      Failure looks like a slider squeezed beside its name or a gap of
      empty lines between them.
- [ ] **A narrow drawer shortens the time, not the line (#2702).** With
      the RH group drawn, narrow the editor until the controls drawer sits
      beside the map at its narrowest, about 18rem. The Forecast reads
      whole, or shortened such as `+24h · 12-17 00:00` with the full time
      in its tooltip, and `(n of 4)` is on the same line. Widen the editor
      and the whole time comes back. Failure looks like the value or `(n of 4)`
      on a line of its own under `Forecast`. `grib-groups.test.ts` holds
      the same at 700, 1000 and 1600 px with the suite's fonts; this check
      is for the fonts on your machine.
- [ ] **hPa everywhere.** Step Level to its last value. The slider, the
      line above the map and the Details read `0.04 hPa`. Failure looks like
      `4 Isobaric surface (Pa)` or any `Pa` without the `h`.
- [ ] **One row style.** The *Temperature · 2 m above ground* row reads that
      over `TMP · +24h`, like the group rows. Its Details start with
      `Message #4`. No row starts with `#`, and nothing above the list says
      "Pick a field to draw it here."

**`F: samples/oisst.nc`**, OISST's `sst` on `time`, `zlev`, `lat` and `lon`.

- [ ] **The NetCDF steppers match.** Draw `sst`. The `time` and `zlev`
      steppers have the same two-line look as the GRIB sliders, the number
      box on the name's line. `zlev`, which has one value, reads `(only
      slice)`; a stepper with more reads `(n of N)`, counting from 1, as its
      number box does. A dimension with no coordinates says the same after its
      name in the line above the map, never `index n`.

**`F:` a NetCDF file of only coordinates** (`extension/src/test/suite/grib-groups.test.ts`
builds one; any file whose rows are all marked "Not drawn" will do).

- [ ] **Exports disabled.** Its map page opens with Export PNG…, Export
      CSV…, Copy View as JSON and Save View… dimmed. Hovering one says
      "Nothing is drawn to export" or "Nothing is drawn to make a view of".
      Failure looks like the buttons gone, or a status line only after a
      click.

## 44. A GeoTIFF whose chain ends early lists the directory it lost (#2416)

`crates/fieldglass-geotiff/tests/left_out.rs` holds the left-out entry for
each way a chain can end (a damaged directory, an offset to none, the
reader's limits, a loop that loses nothing), and
`crates/fieldglass/tests/geotiff_session.rs` the same through `Session`.
`geotiff.test.ts` checks the row in the editor's list. What no test judges
is how the row reads beside the image that drew.

**`F: crates/fieldglass-geotiff/tests/fixtures/hand/second_ifd_no_width.tif`**,
three one-row Byte images whose second directory has no ImageWidth. GDAL
reads only the first.

- [ ] **The first image draws and the second directory is listed.** Open
      the file with Open With, Fieldglass Viewer. `band_data`, 4 by 1, is
      drawn. The list has a *Not read* section with one row, `IFD 1`, with
      the "Not drawn" marker and the plain reason "Fieldglass couldn't
      read its metadata." Open the row's Details: its Reason says the
      directory has no ImageWidth (256), and that it and any IFDs after it
      are not read, so how many there are is not known. Failure looks like
      no *Not read* section, an `image_1` or `image_2` row, the reader's
      words in place of the plain reason, or a count of images lost.

---

## 45. A field Fieldglass can't draw says why in plain words (#2389, #2302)

`extension/src/test/unit/reasons.test.ts` holds every sentence and checks
that none says "yet" or "in this build". `inventory.test.ts`,
`unrenderable.test.ts`, `render.test.ts`, `render-panel-script.test.ts`,
`open-problems.test.ts`, `empty-axis.test.ts`, `grib-groups.test.ts` and
`bufr-page.test.ts` hold each surface. What no test judges is whether the
words read well, and how the "Not drawn" marker looks, which is what the
owner judges on #2389.

**`F:` a GRIB2 file of `regular_latlon_surface.grib2`,
`bifourier_ellipse_ieee32.grib2`, `healpix_n4_ring_refused.grib2` and
`icon_d2_t_2m.grib2` from `crates/fieldglass-grib2/tests/fixtures`, joined
with `cat`.**

- [ ] **Marked, then one sentence.** Each row that can't be drawn starts
      with a small "Not drawn" badge, then one sentence: "Holds bi-Fourier
      coefficients, which Fieldglass doesn't draw.", "The grid description
      is damaged, so Fieldglass can't tell where its points go.", "Its grid
      positions are in separate CLAT and CLON files." with a Choose Grid
      File… button. Failure looks like "Can't be drawn:", "Render not
      available:", "yet", or a row with a reason and no badge.
- [ ] **Details keep the reader's words.** Open the first HEALPix row's
      Details. Its Reason reads "GDS template 3.150 codes Lo, … as missing".

**`F: crates/fieldglass-geotiff/tests/fixtures/rgb_jpeg_ycbcr.tif`**

- [ ] **Imagery by design.** The list reads "A color image (YCbCr), not a
      data field, so Fieldglass doesn't draw it." and the Variable picker
      lists `band_data (color image, not drawn)`.

**`F: crates/fieldglass-zarr/tests/fixtures/stores/v2_problems`** (Open
Zarr Store…)

- [ ] **The toast.** It reads "Nothing in this store can be drawn as a
      map." and says `"names" holds text, not numbers` and `"bz", "ok",
      "x1" and "x2" have only one dimension`, every variable's name in
      quotes. `x2` is listed since #2459 (section 50). Failure looks like
      "array" as the noun, a bare name, or "yet".

**`F: crates/fieldglass-netcdf/tests/fixtures/hdf5_scale_offset_listing.h5`**
(open it as `packed.nc`)

- [ ] **The file page's table.** The table of variables Fieldglass doesn't
      read is headed "Not drawn". Failure looks like "Variables not
      decoded".

**`F: crates/fieldglass-netcdf/tests/fixtures/hdf5_virtual_dataset.h5`**
(#2444)

- [ ] **A virtual dataset is not offered.** `mosaic` is listed with the
      "Not drawn" badge and "A virtual dataset, which HDF5 builds from
      other datasets and Fieldglass doesn't read.", with no Draw button, and
      the Variable picker lists `mosaic (virtual dataset, not read)`.
      `field`, `east` and `west` draw. Failure looks like a Draw button on
      `mosaic`, or "render failed" after choosing it.

**`F: crates/fieldglass-netcdf/tests/fixtures/hdf5_external_storage.h5`**
(#2444)

- [ ] **Values in other files are not drawn as zeros.** `outside` is
      listed as "Stored in a separate file, which Fieldglass doesn't
      read." with no Draw button, the Variable picker lists `outside
      (separate file, not read)`, and its Details say "HDF5 dataset values
      stored in external files are not read". `field` draws, 50 to 55.75.
      Failure looks like
      `outside` drawn as one flat color, which is its fill value, zero.

A row whose cause has a tracking issue links to it, today a LERC GeoTIFF
(#1983) and a Zarr store with rectilinear chunks (#2074). No sample in this
plan has either, so the link is checked by `inventory.test.ts` and
`open-problems.test.ts`, and the conformance case
`zarr/left_out_v3/left_out` holds both hosts to #2074. A Zarr array whose
`zarr.json` or `.zarray` doesn't parse reads "Fieldglass couldn't read its
metadata (zarr.json)."; `reasons.test.ts` and the same conformance case hold
it.

## 46. A NetCDF-4 unlimited dimension is as long as its longest variable (#2433)

`crates/fieldglass/tests/unlimited_dimension_length.rs` holds the lengths,
every value past a variable's own records, region reads across the end of
them, and the time axis, through `Session` and the array seam. What no test
judges is that the editor offers every record.

**`F: crates/fieldglass-netcdf/tests/fixtures/netcdf4_unlimited_longer_variable.nc`**

- [ ] **Every record is offered.** The file page lists `time` as 5 and
      `rec` as 4, and `a`, `b` and `c` as 5 x 2 x 3. Draw `b` and step
      `time` to its fifth record: the six cells read 124 to 129. Failure
      looks like `time` listed as 2, `rec` as 0, or a `time` control that
      stops at its second record.
- [ ] **Past a variable's records is fill.** Draw `a` at its third record:
      the cells read 12 to 17. At its fourth and fifth every cell is
      missing. Failure looks like an error, or values at those records.

---

## 47. netCDF's default fill reads as missing (#2496)

`crates/fieldglass/tests/default_fill_mask.rs` holds every type's default
fill on the classic and NetCDF-4 backings, the byte exception, a
`_FillValue` that replaces the default, a packed short and `NC_NOFILL`,
against `ncdump`. What no test judges is how the editor shows it.

**`F: crates/fieldglass-netcdf/tests/fixtures/netcdf4_unlimited_longer_variable.nc`**

- [ ] **A variable with no `_FillValue` shows its unwritten records as
      missing.** Draw `c` and step `time` to its third record: the cells
      read 212 to 217. At its fourth and fifth every cell is missing, and
      the color bar's range is not stretched to 9.97e36. Failure looks like
      a cell reading 9.96921e+36, or a range that ends there.
- [ ] **The missing times read as gaps.** The `time` control shows a dash
      at its last three records, which are missing (see 48). Failure looks
      like 9.97e36 shown as a time.

---

## 48. A time axis with gaps keeps the dates it has (#2535)

`crates/fieldglass/tests/unlimited_dimension_length.rs` and
`axis_values.rs` hold `AxisValues.coordinatesWithGaps` against
netCDF4-python's reading, the conformance case
`unlimited_gaps/axis_values/time` holds both hosts to it, and
`gapped-time.test.ts` reads the stepper's labels in the real panel, and
since #2559 the breadcrumb, the line plot and a cross-section's rail.
`export-names.test.ts` reads the export names. What no test judges is how
the labels look.

**`F: crates/fieldglass-netcdf/tests/fixtures/netcdf4_unlimited_longer_variable.nc`**

- [ ] **Written records show their dates, missing ones a dash.** Draw `b`
      and step `time` from 1 to 5: it reads `2000-01-01`, `2000-01-01
      06:00`, then `–` three times, beside the position (3 of 5). Failure
      looks like positions alone, or a date at the last three records.
- [ ] **The breadcrumb and export names follow (#2559).** At time 2 the
      breadcrumb ends `time 2000-01-01 06:00`, and Export PNG and Export
      CSV suggest a name ending `_time-2000-01-01-0600`. At time 3 the
      breadcrumb ends `time (3 of 5)` and the names end `_time-index-2`.
      Failure looks like a position at time 2, or a dash in a name.
- [ ] **A line plot along time is labeled with dates (#2559).** Tick Line
      plot, click a cell of `b` and pick `time` for its axis: five points,
      with `2000-01-01` under the first, `2000-01-01 06:00` under the
      second when the plot is wide enough for both, and no label under the
      rest. Failure looks like the axis labeled 0 to 4.

---

## 48. A variable marked `_Unsigned` reads as unsigned (#2550)

`crates/fieldglass/tests/unsigned_netcdf.rs` holds the unsigned values,
sentinels, valid bounds, packing and placement on the classic and NetCDF-4
backings, against netCDF4-python, and `crates/fieldglass-zarr/tests/unsigned_attribute.rs`
a Zarr array. The same test checks the finding reported for `mvu`'s
`missing_value`, stated as 65534 on a short; the editor does not show
findings. What no test judges is how the editor shows the values.

**`F: crates/fieldglass-netcdf/tests/fixtures/netcdf_unsigned_classic.nc`**

- [ ] **Values read unsigned.** Draw `g`. The probe reads 65533, 1, 2
      and 5 in the four cells that have data. The top left cell is
      missing, because it is 65534, outside `valid_range`, and so is the
      bottom middle one, because it holds the default fill, 32769 (#2612).
      The color bar runs from 1 to 65533. Failure looks like a negative
      value such as -3, or 32769 shown as data.
- [ ] **The grid sits where its unsigned coordinates say.** Draw `t`: it
      is placed near 35 N, 40 E. Failure looks like it placed near 30.5 S,
      25.5 W, where the signed coordinates would put it.

---

## 49. A curvilinear grid with few positioned cells is drawn over its own extent (#2614, #2630)

`crates/fieldglass/tests/curvilinear_few_cells.rs` holds the windows and
raster sizes of a 2 × 2 curvilinear grid, whole and with its latitude
masking one cell, a row, a diagonal, a column or three cells, through
`render::project` and `Session::warp`, with columns and rows a float32 step
or 1e-4° off one line, a grid whose rows really are 0.001° apart, and the
refusal of two cells at one place (#2630).
`crates/fieldglass-core/tests/spatial_index.rs` holds the extent of a grid on
two meridians, exact and stored as float32, and the window `render_window`
frames a lookup grid with. What no test judges is how the editor frames it. **Priority**:
the cells are placed by a lookup.

**`F: crates/fieldglass-netcdf/tests/fixtures/netcdf_nug_byte_classic.nc`**

- [ ] **Three cells fill a map of their own extent.** Draw `c` in
      Equirectangular. The map spans about 36 to 37 N and 20 to 21 E, and
      the three cells with a position fill it, with no empty band. Failure
      looks like a strip one degree tall running round the whole globe,
      with the data a small patch in it.

---

## 50. A Zarr array on a dimension of another length is listed (#2459)

`crates/fieldglass-zarr/tests/dimension_clash.rs` checks every array's
axes, notes and values in the four `clash_` archives (v2 and v3, walked
and consolidated), `crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`
the same store as a kerchunk reference document, and
`crates/fieldglass/tests/zarr_zip.rs` what `Session` offers. What no test
judges is how the editor shows the note.

**`F: crates/fieldglass-zarr/tests/fixtures/zips/clash_v2.zarr.zip`**

- [ ] **The array is offered, on unnamed axes.** Open the archive. `wide`
      is in the Variable picker, and the file page's table of variables
      lists it on `phony_dim_3` and `phony_dim_4`. The file page's
      Dimensions section gives their lengths: `phony_dim_3` 3 and
      `phony_dim_4` 6. `wide` draws a 3 x 6 ramp from 400 to 417. `grid` is
      on `x` and `y`. Failure looks like `wide` missing, listed under what
      can't be read, or drawn on `x` and `y`.
- [ ] **The note says why.** Beside `wide`, the note reads `attribute
      "_ARRAY_DIMENSIONS" not read: its dimension "y" has 4 values but this
      axis has 6, so its axes are unnamed.` `grid` has no note. Failure
      looks like no note, or the note on `grid`.

---

## 51. A line along a vertical axis with gaps is drawn as a profile (#2616)

`gapped-profile.test.ts` draws the line along a pressure and a depth axis
with fill values in the real panel, and checks where each point lands,
where the line breaks and what the caption says. What no test judges is
how the plot looks. No committed file has a vertical axis with a gap, so
build one:

```sh
mkdir -p samples/0.7.0 && systemd-run --user --scope -q -p MemoryMax=4G -p MemorySwapMax=0 python3 - <<'EOF'
import netCDF4
import numpy as np

with netCDF4.Dataset("samples/0.7.0/gapped_levels.nc", "w") as d:
    d.createDimension("level", 5)
    d.createDimension("lat", 2)
    d.createDimension("lon", 2)
    level = d.createVariable("level", "f8", ("level",), fill_value=-999.0)
    level.units = "hPa"
    level.positive = "down"
    level[:] = np.ma.masked_values([1000, -999, 500, 250, 100], -999)
    d.createVariable("lat", "f8", ("lat",))[:] = [0, 10]
    d["lat"].units = "degrees_north"
    d.createVariable("lon", "f8", ("lon",))[:] = [0, 10]
    d["lon"].units = "degrees_east"
    t = d.createVariable("t", "f4", ("level", "lat", "lon"))
    t.units = "K"
    t[:] = np.repeat([290, 280, 270, 250, 220], 4).reshape(5, 2, 2)
EOF
```

**`B: samples/0.7.0/gapped_levels.nc`**

- [ ] **The line stands upright, broken at the missing level.** Draw `t`,
      tick Line plot, click a cell and pick `level` for its axis. The plot
      is a profile: 1000 at the bottom, 100 at the top, 500 a little under
      a third of the way up (log pressure), and no stroke between 1000 and
      500. The caption ends `4 of 5 points · 1 point with no level value is
      not drawn`. Failure looks like a line across the page with 0 to 4
      under it, or a stroke joining 1000 and 500.
- [ ] **A slice at the missing level is not marked.** Step `level` to 2:
      the stepper shows `–`, and the profile has no dashed rule across it.
      Failure looks like a rule along the top or bottom edge of the plot.

---

## 52. An unnamed axis does not take the name of a dimension called `phony_dim_0` (#2640)

`crates/fieldglass-netcdf/tests/phony_name_taken.rs` checks each fixture's
dimensions and axes against netCDF-C, and
`crates/fieldglass/tests/phony_name_taken.rs` what `Session` offers and
reads. What no test judges is the editor's file page.

**`F: crates/fieldglass-netcdf/tests/fixtures/netcdf4_phony_name_taken.nc`**

- [ ] **`b` is on axes of its own lengths.** Open the file. The file page's
      Dimensions section lists `phony_dim_0` 7, `phony_dim_1` 5 and
      `phony_dim_2` 4, each once. `b` is on `phony_dim_1` and
      `phony_dim_2` and draws a ramp 4 cells wide and 5 high, from 0 to 19.
      Failure looks like `phony_dim_0` listed twice, or `b` drawn with more
      than 20 cells.

---

## 53. A Web Mercator map away from the equator is drawn in its true shape (#2664)

`crates/fieldglass/tests/web_mercator_aspect.rs` pins the raster sizes
through `render::project` for a lat/lon grid, a curvilinear grid and a list
of cells, over their own windows and over a named one, under the display
floor and past it, on Web Mercator and on Equirectangular with Bounds, and
checks that the probe reads every pixel the map draws.
`crates/fieldglass/tests/sized_output_raster.rs` checks that a rotated or
Lambert grid takes its window's shape in degrees on Equirectangular, with
Bounds or without (§54). What no test judges
is the picture the panel shows. **Priority**: every pixel's row is placed
by the Mercator formula.

**`F: crates/fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2`**

- [ ] **The whole world is square.** Draw the field in Web Mercator with
      Coastlines on. The image is as tall as it is wide, Export PNG writes
      720 × 720, and the coastlines sit on the field's land and sea edges.
      Failure looks like an image twice as wide as it is tall, or a PNG of
      720 × 365.
- [ ] **A window at 50 to 60°N is taller than wide.** Set Bounds to 50 to
      60 N and -10 to 2 E. In Web Mercator the image is about two thirds as
      wide as it is tall, and Export PNG writes 492 × 720. Failure looks
      like an image wider than it is tall, or a PNG of 720 × 365.
- [ ] **The probe follows the Mercator rows.** In that window, hover over
      the coast of Scotland and then over the North Sea. The readout's
      latitude and longitude are those of the place under the pointer, to
      about one grid step. This only shows how the panel maps the pointer
      to a row: one that read it linearly in latitude would land a few
      degrees south near the top of the image.
- [ ] **An Equirectangular Bounds window keeps its shape.** Switch to
      Equirectangular and set Bounds to 0 to 60 N and 0 to 10 E. The image
      is six times as tall as it is wide, and Export PNG writes 118 × 720. Clear Bounds: the whole world is drawn twice as wide as
      tall again. Then zoom in with the wheel from the whole world: the
      first tick turns Bounds to Manual, and the image keeps its size on
      screen and the place under the pointer stays put. Failure looks like
      the Bounds window drawn twice as wide as tall, or the map jumping a
      few pixels on the first tick.

## 54. A rotated or projected grid is drawn on Equirectangular in its true shape (#2683)

`crates/fieldglass/tests/projected_degree_shape.rs` checks, through
`render::project`, that every committed rotated or projected fixture is drawn
within 1% of its window's shape in degrees, that HRRR has about one pixel a
cell, that a grid under the floor keeps its copy's pixels, and that Bounds
over a grid's own window draws the same raster. What no
test judges is the picture the panel shows. **Priority**: the first zoom tick.

**`F: crates/fieldglass-grib2/tests/fixtures/hrrr_complex_spd_lambert.grib2`**

- [ ] **The United States has its shape.** Draw the field in
      Equirectangular with Coastlines on. Export PNG writes 2105 × 905, and
      the coastlines sit on the field's land and sea edges. Failure looks
      like a PNG of 1799 × 1059, with the country squeezed from east to west.
- [ ] **The first zoom tick keeps the map.** Zoom in with the wheel from the
      whole grid. The first tick turns Bounds to Manual, and the image keeps
      its size on screen and the place under the pointer stays put. Failure
      looks like the map jumping or changing shape on the first tick.

**`F: crates/fieldglass-grib2/tests/fixtures/rotated_latlon_surface.grib2`**

- [ ] **A rotated grid is wide.** In Equirectangular, Export PNG writes
      866 × 310, and the field spans 0 to 180°E. Failure looks like a PNG of
      372 × 720, taller than wide.

## 55. A field with one value everywhere is drawn in the bar's middle color (#2669)

`crates/fieldglass/tests/color_range_rules.rs`
(`a_constant_field_paints_the_middle_of_the_ramp`) renders A − A and A ÷ A
through `Session` and checks every pixel is lookup-table entry 128, the
ramp's middle, and that the shader's arithmetic picks the same entry.
`fieldglass-napi`'s `a_constant_field_paints_the_middle_and_nothing_past_an_end`
does the same through the addon's warp, nearest and bilinear, and checks no
cell is counted below or above the range. What no test judges is the picture
the panel and the exported PNG show. **Priority**: a bilinear warp puts some
pixels a rounding error off the value.

**`F: crates/fieldglass-grib2/tests/fixtures/gfs_c255_latlon.grib2`**

- [ ] **A field compared with itself is the bar's middle color.** Turn on
      Compare with Field B the same field, as A − B. The map is one color,
      the color at the middle of the bar, where the bar writes 0. Export
      PNG and check the same in the file. Failure looks like a map in the
      bar's bottom color (navy on a diverging map) with the bar's middle
      white.

**`F: crates/fieldglass-grib2/tests/fixtures/rotated_latlon_surface.grib2`**

- [ ] **A constant 273.15 K field is the bar's middle color, with no
      triangles.** The field is 273.15 K at every point. Draw it in the
      source view, then in Mollweide with Bilinear resampling. Both times the
      map is one color, the bar's middle color, and the bar shows no
      triangle above or below the ramp. Failure looks like the bar's bottom
      color, or, under Bilinear, triangles for values below and above the
      range.

---

## 56. BUFR: a flag value of 0, the heading of a file with no map, and a one-station map (#2677)

`extension/src/test/suite/bufr-page.test.ts` checks that every `0 08 042` of 0
in `dwd_temp.bufr` reads *(no flag set)*, that the TEMP's one station is drawn
with coastlines around it, that the heading of `srals3_eumetsat.bufr` and of
a truncated file says no message can be read, and that a listing that fails
keeps its reason at the top. `crates/fieldglass-bufr/tests/decode.rs`
(`a_flag_table_zero_gives_the_entries_that_say_what_a_clear_flag_means`)
checks 0 31 031's meaning for 0 and 1. `crates/fieldglass/src/render/points.rs`
holds the 10° least extent for one station or stations at one place, and
the window inside Web Mercator's band.
What no test judges is whether the one-station map gives the station enough
context.

**`F: crates/fieldglass-bufr/tests/fixtures/dwd_temp.bufr`**, a DWD sounding
from one station, Idar-Oberstein; **`F: crates/fieldglass/tests/fixtures/srals3_eumetsat.bufr`**,
whose one message is refused for local tables Fieldglass doesn't have.

- [ ] **A flag of 0.** Open `dwd_temp.bufr` and scroll the table to a
      *0 08 042 Extended vertical sounding significance* row whose value is
      0. Its meaning reads *(no flag set)*, since this table gives a clear
      flag no meaning. A row with flags set lists their names. Failure looks
      like *(not in the table)* on a 0.
- [ ] **One station has a map around it.** On the same page, the map draws
      the one station with the North Sea coast and the borders of Germany,
      France and their neighbors around it, about 10° across. Failure looks
      like a lone dot on an empty map.
- [ ] **The heading agrees with the table.** Open `srals3_eumetsat.bufr`. The
      line under the file name reads *No message in this file can be read, so
      there is no map.*, and the report says *No message in this file can be
      read.* Failure looks like a heading that says the reports are listed.

---

## 57. A small grid's PNG keeps the color bar's ticks and the colormap's name (#2675)

`extension/src/test/suite/colorbar.test.ts` ("a small grid's PNG keeps its
round values and its whole caption, at a height from the field alone
(#2675)") exports `regular_latlon_surface.grib2` in the source view from a
narrow and a wide panel and checks both PNGs have the ticks 311.1, 300.0,
290.0, 280.0 and 270.5, the caption drawn whole, a band of label ink per
tick, and the same 172 px column. What no test judges is whether the taller
column reads well beside a 16 × 31 map.

**`F: extension/src/test/fixtures/regular_latlon_surface.grib2`**

- [ ] **The PNG's bar has its round values and "K · Viridis", at one
      height.** Open the field in the source view in a narrow panel and
      Export PNG, then widen the panel and export again. Both bars beside
      the small map write 311.1, 300.0, 290.0, 280.0 and 270.5, their
      caption reads `K · Viridis` in full, and the two images are the same
      height. The column is taller than the map, and the line under it
      sits below the column, not over it. Failure looks like only the two
      end values, a caption of `K`, or images of different heights.

---

## 58. Tab through the drawer in a short editor moves only the drawer (#2673)

`extension/src/test/suite/drawer-focus-scroll.test.ts` focuses every drawer
control in turn, as Tab does, in a short editor group: in the editor with the
file's list above the map, open and closed, and in a render panel alone and
comparing two fields. It checks the page never scrolls, the map never moves,
and each control is inside the drawer's box on screen. `bufr-page.test.ts`
does the same for the BUFR page's message list. What no test judges is real
Tab presses in a real window, which the tests stand in for.

**`F: extension/src/test/fixtures/regular_latlon_surface.grib2`**

- [ ] **The map stays put while Tab walks the drawer.** Split the editor
      down and drag the split until the editor is about 300 px tall. Make
      it narrow enough that the file's list sits above the map while the
      drawer is still beside it (about 700 px wide). Click the Controls
      button, then press Tab through every control to the end of the drawer.
      The drawer scrolls to each control; the map, the header and the list
      do not move. Failure looks like the whole page jumping up by about the
      list's height when the focus reaches the lower half of the drawer.

**`F: crates/fieldglass-bufr/tests/fixtures/synop_compressed.bufr`**

- [ ] **The map stays put while Tab walks the message list.** In the same
      short editor, open the file, click the message's heading in the list
      and press Tab down to the last subset. The list scrolls; the map and
      the heading above it do not. Failure looks like the page moving up a
      few lines as the focus reaches the bottom of the list.

---

## 59. Compare's Field B starts on another field (#2686)

`extension/src/test/suite/compare-start-b.test.ts` drives each rule through
the real editor and panel: the GRIB order (A's parameter on A's grid, then
A's grid, then any other message), the NetCDF step (the time axis first, the
previous step on the last), Field B following A until it is picked, a pick
kept through a step of A and a hide and show, an axis swap, a new variable,
the panel's own saved state with and without a Field B (and one saved before
#2686, whose Field B on A itself starts afresh), and a variable with one step
on every held axis. Whether Field B was picked is kept only in the panel's own
state, which a reload or a hide and show restores. A view file from Save View,
Copy View or an exported PNG keeps the Field B it names when it has Compare
on, and lets it follow A when Compare is off.
What no test judges is whether the first difference looks like a useful
guess.

**`B: samples/0.6.0/ncep_air_daily_2024.nc`** (`air`, 366 days)

- [ ] **priority. The first difference is not blank.** Open `air` and set
      Compare to A − B without touching Field B. Field B's `time` stepper
      reads step 2 of 366, the day after A, and the map is a day-to-day
      change in blues and reds, not one color. Failure looks like Field B on
      step 1 and a map in the bar's middle color.
- [ ] **Field B follows A until you pick it.** Move A's `time` to step 100:
      Field B reads step 101. Move A to step 366: Field B reads step 365.
      Now move Field B to step 10, then A to step 50: Field B stays on step
      10. Run *Developer: Reload Webviews*: Field B is still on step 10.
      Pick another variable and come back to `air`: Field B is one step
      after A again. Failure looks like a picked Field B that jumps with A,
      or one left on A's step.

**`B: samples/0.6.0/grib2_leads.grib2`** (TMP at 2 m, −6 h and +6 h)

- [ ] **GRIB starts on the same parameter at another time.** Draw message 0
      and set Compare to A − B: Field B reads `#1 · TMP · 2 · +6h`, and the
      map is not one color. On `B: samples/0.6.0/six_fields.grib2`, draw
      message 1 (TMP 2 m): Field B starts on message 2, the next TMP at 2 m,
      not message 0 (PRES). On `F: crates/fieldglass/tests/fixtures/palette_defaults.grib2`,
      draw message 3 (the spread of the average direction): Field B starts on
      message 4, not message 5, the mean.

**`F: extension/src/test/fixtures/ersst_v5_187001_cdf1.nc`** (`sst`, one
month, one level)

- [ ] **With nothing to step, Field B is A.** Set Compare to A − B: both of
      Field B's steppers read step 1 of 1, and the ocean is one color, the
      bar's middle (#2669), since there is no other field of `sst` to
      compare with. Failure looks like an error, or steppers that can move.

---

## 60. A Bounds box across the date line is drawn, and one with no area is refused (#2695)

`crates/fieldglass/tests/dateline_bounds.rs` renders and warps a global grid
through `Session` over 179 to -179.5 and checks the raster is the 179 to
180.5 one, bit for bit, and that a box zero wide or zero high is refused.
`extension/src/test/suite/bounds-dateline.test.ts` types the same boxes into
the panel's Bounds fields. What no test judges is the map the panel shows.
**Priority**: the gesture preview reads the typed window too, so zooming and
panning from it is where a wrong reading shows.

**`F: crates/fieldglass-grib2/tests/fixtures/ecmwf_ccsds_latlon.grib2`**

- [ ] **A box typed across the date line draws the strip either side of
      it.** Pick Equirectangular, set Bounds to Manual, and type latitude
      -30 to 30 and longitude 179 to -179.5. The map is a narrow tall strip
      around 180°, not the whole globe. Type 180.5 as the east edge instead:
      the map does not change. Scroll to zoom in and out on it: the map
      stays on the strip and follows the pointer. Failure looks like the
      whole globe drawn with no message, or a jump when zooming starts.
- [ ] **A box with no area is refused with a message.** Type longitude 10
      to 10, then, with longitude 0 to 60, latitude 10 to 10. Each time the
      panel says the window encloses no area, and does not draw the globe.
      Failure looks like the whole globe drawn with no message.
- [ ] **A latitude past a pole is refused with a message (#2810).** With
      longitude 10 to 60, type latitude -30 to 95. The panel says the
      window's north edge is 95, a latitude past a pole, and draws nothing
      new. Type 90: the box is drawn up to the pole, and Copy View as JSON
      copies it. Failure looks like a map drawn for 95, or Copy View saying
      the view was refused.
- [ ] **A saved view keeps the box.** With the box 179 to -179.5 drawn,
      press Save View…, close the panel and the editor, and open the
      `.fgview.json` with Open View…. The same strip is drawn, with Bounds on
      Manual and the east edge shown as 180.5. Failure looks like the view
      opening on Auto over the whole globe.

---

## 61. High contrast marks the BUFR subset shown, and Ctrl+1 brings back the focus ring (#2678)

`extension/src/test/suite/bufr-page.test.ts` checks that in High Contrast
and High Contrast Light the subset shown has a border in the theme's contrast
color, doubled inside, that another subset has neither, that the dashed
line under the pointer is drawn clear of that mark, and that after
Ctrl+1 the subset that had the focus has it back with its ring.
`extension/src/test/suite/keyboard.test.ts` does the same for the drawn row
of the map page's list and for the file page's table box. A test can't click,
and the ring that went missing followed a real click, so for the list it holds
that the page asks for the ring as it gives the focus back; `commands.test.ts`
holds the same for the focus Compare With… moves. What no test sees
is the real click and the real Ctrl+1 key.

**`F: crates/fieldglass-bufr/tests/fixtures/synop_compressed.bufr`** and
**`F: crates/fieldglass-grib1/tests/fixtures/ensemble_member_ecmwf.grib1`**.

- [ ] **The subset shown, in High Contrast.** Pick *Default High Contrast*
      and open `synop_compressed.bufr`. *Subset 0* has an orange border twice
      as thick as the others' blue one. Hover it: a dashed line shows just
      outside it. Press *Subset 5*: the mark moves to it. Do the same in
      *Default High Contrast Light*, where the mark is blue on a filled
      button. Failure looks like a subset shown that looks like the rest, or
      no dashed line on it under the pointer.
- [ ] **Ctrl+1 on the map page.** Open `ensemble_member_ecmwf.grib1` and
      click a row of the list with the mouse to draw it. Click in the
      Explorer, then press Ctrl+1. The row has the focus ring. Failure looks
      like the row focused with no ring, or the focus at the top of the page.
- [ ] **Ctrl+1 on the BUFR page.** On `synop_compressed.bufr`, click
      *Subset 3*, click in the Explorer, then press Ctrl+1. *Subset 3* has
      the focus ring, and the arrow keys move from it. Failure looks like no
      ring and the arrow keys doing nothing.

---

## 62. Compare With across two spectral files shows the full-detail value (#2769)

`crates/fieldglass-napi/src/across.rs`,
`two_files_combine_messages_as_one_file_for_every_op_and_every_call`, holds
every op's map, probe, isolines and zonal mean across two files to the same
pair in one file, for a T383 and a T63 field in each edition, and checks the
probe across two files carries the full-detail value. What no test sees is
the readout the panel shows.

**`F: crates/fieldglass-grib2/tests/fixtures/spectral_simple_t383.grib2`** and
**`spectral_simple_t63.grib2`**, both drawn on the same half-degree grid.

- [ ] **The Compare readout has both values.** Draw the T383 file, then the
      T63 file. On the T383 map run *Compare With…*, pick the T63 file, then
      *Difference (A − B)*. Click a point: the readout reads `… shown · … at
      full detail (T383)`, as a click on the T383 map alone does. Set the
      difference the other way round, from the T63 map: the `(T383)` part
      stays. Failure looks like a single value on the difference map.

---

## 63. An HDF5 dataset with no dimension scales is on the axes netCDF-C gives it (#2752)

`crates/fieldglass-netcdf/tests/hdf5_phony_groups.rs` compares every
dimension and every variable's axes in four files with what netCDF-C reads
back, across groups and beside real dimensions, and reads the values of a
nested and a joined variable. What no test judges is how the editor's file
page lists a nested group's unnamed axes.

**`F: crates/fieldglass-netcdf/tests/fixtures/hdf5_phony_groups.h5`**

- [ ] **Each group's axes are its own, numbered across the file.** Open the
      file. The file page's Dimensions section lists `g/h/phony_dim_0` 3,
      `g/h/phony_dim_1` 4, `g/phony_dim_2` 5, `g/phony_dim_3` 3 and
      `phony_dim_4` 3, each once. `g/h/d` is on the first two and draws a
      ramp 4 cells wide and 3 high, from 1 to 12. Failure looks like
      `phony_dim_0` to `phony_dim_2` listed without a group, or `a` and
      `g/c` on one axis.

## 64. A NetCDF-4 variable named like one of its dimensions keeps its name (#2768)

`crates/fieldglass-netcdf/tests/hdf5_non_coord_names.rs` compares every
variable's name, axes and values with netCDF4-python's in two files, and
`crates/fieldglass/tests/kerchunk_netcdf_dimensions.rs` reads the same
names through a kerchunk reference. What no test judges is the editor's
file page and the map the names place.

**`F: crates/fieldglass-netcdf/tests/fixtures/netcdf4_non_coord_named_dims.nc`**

- [ ] **The variable is listed as `x`, and places `v`.** Open the file. The
      file page lists the variables `lat`, `v`, `x` and `g/z`, and no name
      starting `_nc4_non_coord_`. `v` draws on the map near 10 to 13° N and
      100 to 104° E, 4 cells wide and 3 high. Failure looks like
      `_nc4_non_coord_x` in the list, or `v` drawn in its own grid with no
      map.

---

## No manual check

`[Unreleased]` entries, or parts of them, with no check above, and why.

- **#2789, a long `_FillValue` or `missing_value` list read in a search per
  cell.** No manual check: no sample has such a list, and the cells masked
  are unchanged. `crates/fieldglass-netcdf/tests/long_sentinel_lists.rs` and
  `crates/fieldglass-zarr/tests/long_sentinel_lists.rs` read 100,000 values
  over 100,000 cells within a bound, and check which cells are masked.
- **#2788, a NaN cell masked in the raw read under a NaN `_FillValue` or
  `missing_value`.** No manual check: the editor reads values through a
  `Session`, whose CF rule already masked such a cell. The one change it
  shows is the wording of a refusal: a latitude or longitude axis whose fill
  is NaN and that holds a NaN is refused as holding a fill value rather than
  NaN, and it was refused either way.
  `crates/fieldglass-netcdf/tests/nan_sentinel.rs` reads
  `nan_sentinel_classic.nc` and `nan_sentinel_netcdf4.nc` raw and physical,
  and checks both mask the same cells;
  `crates/fieldglass/tests/non_finite_coordinates.rs` checks the refusal.
- **#2766, a Bounds box with only some of its edges is refused.** No manual
  check: the panel never sends one. It sends all four edges or none, so an
  emptied field draws the grid's own window, as before.
  `extension/src/test/suite/bounds-dateline.test.ts` empties each of the 14
  partial sets of fields and checks that no message carries a partial box
  and the grid's own window is drawn. `crates/fieldglass/tests/partial_bounds.rs`
  checks that Rust refuses each set on Equirectangular and Web Mercator,
  naming the edges left out, and ignores it on every other target.
- **#2782, every value of a multi-valued `missing_value` masked in the raw
  read.** No manual check: the editor reads through a `Session`, whose CF
  rule already masked every value, so nothing it shows changes.
  `crates/fieldglass-netcdf/tests/multi_missing_value.rs` reads
  `multi_missing_value_classic.nc` and `multi_missing_value_netcdf4.nc`
  raw and physical, and checks both mask the same cells.
- **#2765, the busy box on a map too short or narrow to hold it.** No
  manual check: none of the plan's samples draws so small a map.
  `extension/src/test/suite/busy-box.test.ts` draws maps about 17, 23 and
  30 px tall and one narrower than the box, and checks that the whole box is
  seen and Cancel is on top, in dark, light and both high contrast themes.
- **#2754, a flag's state in the meaning cell.** No sample the editor
  opens has a flag whose entry gives both states: the one altimeter file,
  `srals3_eumetsat.bufr`, is refused. `crates/fieldglass/tests/bufr_session.rs`
  (`a_flag_cell_says_the_state_of_each_flag_and_names_unlisted_bits`) reads
  `flags.bufr`, eccodes-encoded 0 40 023, 0 40 011, 0 33 052 and 0 25 096
  values, and holds the exact cell text of each; `fieldglass-bufr`'s
  `decode.rs`, `hostile.rs` and `code_flag_tables.rs` hold the meanings bit
  by bit, a flag narrowed by 2 06, and the list of marked entries.
- **#2770, 0 25 096 bit 2 without the heading for bits 3 and 4.** The same
  sample gap as #2754. The same session test holds 0 25 096's cell text,
  and `code_flag_tables.rs` holds 0 25 096's entries and that no other flag
  entry carries a heading for other bits.
- **#2737, a GRIB group's cells are indexed by position.** The sliders show
  what they showed; only the time a drag step takes changed, and only on a
  group far larger than a committed sample. `extension/src/test/unit/grib-groups.test.ts`
  holds every answer to a look at every cell over several group shapes, and
  times a fill of 480 runs by 40 forecasts.
- **#2679, the ICON grid note keeps its addresses and file names in the
  sentence.** Its layout is measured in a real webview by
  `extension/src/test/suite/inline-code.test.ts`, in a dark and a high
  contrast theme, with the addresses, long file names in a narrow page, and
  the header dump that keeps its two lines.
- **#2694, a short NetCDF-4 variable through a kerchunk reference.** The
  editor opens no kerchunk reference as a store: only the library does,
  through `fieldglass-fetchplan`'s `KerchunkObjects`. `crates/fieldglass/tests/kerchunk_netcdf_unlimited.rs` reads
  `netcdf4_unsigned_unwritten.nc` directly and through its reference, and
  holds the two to the same dimensions, axes and values, with `ur` read 4
  long and missing past its 2 records. The store's unit tests in
  `crates/fieldglass-zarr/src/store.rs` hold a store that is not a
  reference to the #2459 lengths, which §50 checks in the editor.
- **#2746, kerchunk's `phony_dim_N` and a short coordinate through a
  reference.** The editor opens no kerchunk reference as a store, as for
  #2694. `crates/fieldglass/tests/kerchunk_netcdf_dimensions.rs` reads
  `no_dimension_scales.h5` and `short_time_coordinate.nc` directly and
  through their references, and holds the two to the same dimensions, axes,
  shapes and values.
- **#2751, a variable in a group on a dimension of a group above it,
  through a reference.** The editor opens no kerchunk reference as a store,
  as for #2694. `crates/fieldglass/tests/kerchunk_netcdf_dimensions.rs`
  reads `nested_group_dimensions.nc` directly and through its reference, and
  holds the two to the same dimensions, axes, shapes and values, and the
  same `Session::dimensions` and `Session::variables`.
- **#2776, a group's dimension of another length than the one above,
  through a reference.** The editor opens no kerchunk reference as a store,
  as for #2694. `a_group_that_gives_a_name_another_length_keeps_its_own_dimension`
  in `crates/fieldglass-zarr/src/store.rs` opens one Zarr store as a
  directory and as a reference and holds the two to the same dimensions,
  axes, values and findings. `crates/fieldglass/tests/kerchunk_netcdf_dimensions.rs`
  reads `unlimited_nested_chunked.nc` and `unlimited_sibling_chunked.nc`
  directly and through their references, and holds the two to the same
  dimensions, axes and values.
- **#2802, a coordinate variable of two dimensions through a reference.**
  The editor opens no kerchunk reference as a store, as for #2694.
  `crates/fieldglass/tests/kerchunk_netcdf_dimensions.rs` reads
  `scale_2d_coordinates.nc`, `scale_2d_square.nc`, `scale_2d_in_group.nc`
  and `station_coordinate.nc` directly and through their references, and
  holds the two to the same dimensions, axes, placement and values, with
  the same `Session::dimensions` and `Session::variables` for the first
  three. The one difference is the second axis of `p/station`, unnamed
  through the reference, as nothing in it names `p`'s `nv`. It also reads
  `scale_guess_station.nc`, `scale_guess_level.nc` and
  `scale_square_repeat.nc`, where the reference puts the axis on a
  dimension the file doesn't, and `scale_cube.nc` and `scale_two_fit.nc`,
  where it keeps the scale's name out of two dimensions of the length, and
  holds each to its `zarr.reference.scale-axis` finding.
- **#2688, `Session::warp` sizes its raster to the window.** The editor
  never calls it: the Node addon has no warp, and the extension draws
  through `render`. The npm package's `Handle.warp` is replayed by the
  conformance suite in CI (`node crates/fieldglass-wasm/tests/node/conformance.mjs`),
  whose warp cases with a window and on rotated or projected grids hold the
  new sizes. The rule is pinned through `Session::warp` in
  `crates/fieldglass/tests/sized_output_raster.rs`
  (`a_warp_over_a_window_takes_the_cells_it_covers`: a 1° square on the
  global 0.25° `ecmwf_ccsds_latlon.grib2` is 4 × 4, where 0.6.2 gave
  1440 × 721) and for `warp_display` in `crates/fieldglass/tests/display_field.rs`.
- **#2793, the edge rows and columns of a grid are drawn over its own area.**
  The change moves the map's edge pixels by an ulp, which is too small to
  judge by eye except as a blank line of pixels at an edge or a lost row of
  a two-row strip, both of which the tests count. `crates/fieldglass/tests/box_edge_pixels.rs` pins it
  through `render::project` on Equirectangular and Web Mercator: 1440 × 2
  strips at every whole degree from the equator to 80°N keep both rows,
  1440 × 40, 1440 × 8 and a 20 × 20 grid at 50°N keep every row with no
  blank edge, a sweep of regional lat/lon grids moved in small steps has no
  blank edge row or column, and so do the N8 Gaussian band and Mercator
  grids. The `warp` unit test `a_box_targets_edge_pixels_are_its_window_edges`
  checks the edge pixels are the window's edges exactly.
- **#2706, a lat/lon or Gaussian grid of non-square cells is drawn in its
  true shape.** The owner judges the change from the before and after
  renders in the PR (the `samples/` O32 grid is drawn 9% less wide for its
  height, O1280 moves by 0.2%), and the grid now takes the path section 54
  already zooms and pans. `crates/fieldglass/tests/non_square_cells.rs` pins it through
  `render::project`: every committed fixture of non-square cells within 1%
  of its window's shape (O32 was 1.098 of it), a MERRA-2-shaped 576 × 361
  grid at 806 × 403 (was 720 × 451), a Bounds box over each one's own
  window drawing its Auto raster pixel for pixel, square-cell fixtures
  keeping their copy, a strip keeping every row (720 × 2 cells of 0.5° by
  0.25° at 2880 × 2) on Equirectangular and Web Mercator, a band too long
  for that keeping as many rows as fit, and `Session::warp` over the
  grid's own window. The
  same strip in the panel is `thin-slice.test.ts` (#1251).
- **#2778, a thin strip on a Mercator-projection grid keeps every row in
  view.** No manual check: no committed GRIB Mercator sample is a strip.
  `crates/fieldglass/tests/non_square_cells.rs` scans Bounds boxes over
  Mercator-projection strips of 2 and 3 rows at the equator and 60°N,
  coarse grids to 80°N and a 720 × 321 grid to 70°N on both box targets,
  with every row wholly inside a box on a pixel, and
  `rows_shown_never_drop_as_a_mercator_grid_gains_rows`.
- **#2792, a Bounds box thinner than a grid row is not drawn tens of
  thousands of pixels wide.** No manual check: the same file pins a global
  0.25° grid under 0.005°S to 0.005°N round the world at 1440 columns with
  its row shown on both box targets, a grid finer than a pixel left at its
  size, raises that show a new row made, and no map edge past 32,767 pixels
  over a sweep of thin boxes and the committed fixtures that passed it.
- **#2703, a window narrower than one column is held to the rows the grid
  has in it.** It takes a typed Bounds box far narrower than a grid column;
  the wheel zoom keeps the box's shape and never reaches one. The sizes are
  pinned through `render::project` on both box targets and through
  `Session::warp` in `crates/fieldglass/tests/narrow_window_height.rs` (a
  box 60° tall and 0.001° wide on a global 0.25° grid is 1 × 720 on the map
  and 1 × 240 from a warp, where both were 1 × 60,083), with a window taller
  than the grid keeping every column, HRRR zoomed out on Web Mercator
  included, in the same file and in `web_mercator_aspect.rs`.
- **#2615, a decode reads only the attributes its mask uses.** Nothing the
  editor shows on a sample changes: every variable a committed NetCDF
  fixture lists decodes to the same values, and the change is in what is
  read. `hdf5_mask_attributes.h5` and `hdf5_mask_attributes_shared.h5` hold
  the mask attributes compact, dense, shared and of a committed type, and
  each storage gives the same mask
  (`crates/fieldglass-netcdf/tests/hdf5_mask_attributes.rs`). The bytes read
  for `hdf5_shared_attribute_storage.h5` are bounded in
  `a_decode_reads_no_dense_attribute_its_mask_does_not_name`
  (`crates/fieldglass-netcdf/tests/hdf5_shared_blocks.rs`).

- **#2667, a caller's bad synthesis grid or range is `InvalidRequest`.** No
  host reaches the spectral refusals: the editor, the npm package and the
  addon synthesize only the map and single points. `openStore` given ranges
  that disagree still throws `invalid_option`, which
  `crates/fieldglass-wasm/tests/node/zarr.mjs` checks. The refusals are in
  `crates/fieldglass-core/tests/invalid_request.rs` and the readers' in
  `crates/fieldglass-grib1/tests/spectral_render.rs` and
  `crates/fieldglass-grib2/tests/spectral_render.rs`.

- **#2697, a caller's bad index, region, axis or array name is no longer
  `Parse`.** No host reaches these refusals: the `Session` checks a
  variable's name, its axes and its held indices before it reads, so the
  editor, the npm package and the addon throw what they threw. The
  refusals are in `crates/fieldglass-core/tests/caller_arguments.rs`,
  `crates/fieldglass-grib1/tests/index_out_of_range.rs`,
  `crates/fieldglass-grib2/tests/index_out_of_range.rs`,
  `crates/fieldglass-netcdf/tests/caller_arguments.rs`,
  `crates/fieldglass-geotiff/tests/unknown_array.rs` and
  `crates/fieldglass-zarr/tests/unknown_array.rs`.

- **#2748, a region with a range that runs backward is refused by every
  reader.** No host reaches this refusal: no call of the editor, the npm
  package or the addon takes a region, and the `Session` builds every
  region it reads from checked indices and boxes, so nothing they throw
  changes. The refusals are in
  `crates/fieldglass-zarr/tests/backward_region.rs` (directory and zip),
  `crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs` (kerchunk),
  `crates/fieldglass-geotiff/tests/backward_region.rs` and
  `crates/fieldglass-netcdf/tests/caller_arguments.rs`.

- **#2729, a name lookup of a left-out array is refused for its cause.**
  The editor never looks a variable up by name, and its axis and line
  reads go by index. `variable(name)` in the npm package and the addon is
  pinned by the conformance cases `error/variable/left_out_unsupported_type`
  and `zarr/left_out_v3/variable_*`, and the Rust calls in
  `crates/fieldglass/tests/left_out_by_name.rs`.

- **#2653, a GeoTIFF `GDAL_METADATA` `sample` with a comma is listed.**
  Findings are added, which the editor does not show, and no value read
  changes. `crates/fieldglass-geotiff/tests/arrays.rs` holds the findings and
  the scales each band reads.

- **#2641, a GeoTIFF `GDAL_METADATA` item whose `sample` is not the band it
  states is listed.** Findings are added, which the editor does not show, and
  no value read changes. `crates/fieldglass-geotiff/tests/arrays.rs` holds
  the findings and the scales each band reads.

- **#2650, a curvilinear grid whose rows are much closer than its columns is
  drawn with no holes.** No sample in this plan has such a grid.
  `crates/fieldglass-core/tests/spatial_index.rs` checks that `nearest`
  answers every point inside a 20 × 20 grid at aspects up to 1,000:1 either
  way, and `crates/fieldglass/tests/curvilinear_few_cells.rs` that a 2 × 2
  grid at those aspects draws every pixel of its window through
  `render::project` and `Session::warp`, and the raster sizes. Whether a
  grid's cells are measured, a CF trajectory file (`trajectory_lookup.rs`)
  and rows shuffled along one axis, is not visible by eye either.

- **#2651, a global lookup grid keeps every meridian under a large cutoff.**
  Only `SpatialIndex::with_max_distance` sets one, and the editor never calls
  it. `a_global_grid_covers_every_meridian_whatever_its_cutoff` in
  `crates/fieldglass-core/tests/spatial_index.rs` covers it.

- **#2660, a list of a few cells and a small grid on a Robinson or Equal
  Earth map are drawn in the right shape.** The Robinson and Equal Earth
  canvas of a grid under the display floor moves by at most 10 rows of 360,
  which is not visible by eye. Mollweide does not move. A list too short to
  reach the floor is built in the tests. ICON-D2 keeps 941 × 576
  (`crates/fieldglass/tests/unstructured_attach.rs`).
  `crates/fieldglass/tests/list_of_cells.rs` pins the list sizes through
  `render::project`, `crates/fieldglass/src/render.rs` the Robinson and
  Equal Earth sizes, and the napi characterization golden the 40 Robinson
  and Equal Earth renders that moved.

- **#2621, a GeoTIFF no-data, scale or offset read as other than stated is
  listed.** Findings are added, which the editor does not show, and no sample
  in this plan states a no-data that begins with a non-ASCII space, or a
  negative one past 2^64, the two cases whose cells change. `crates/fieldglass-geotiff/tests/arrays.rs` holds the
  findings and the masked values, and `crates/fieldglass/tests/findings.rs`
  the findings through a session on the GDAL-read `hand/nodata_casts.tif`.

- **#2570, a fill or valid bound that is no value of its variable's type.**
  The editor does not show findings, and no sample in this plan states such
  a bound where ignoring it changes what is drawn: `mirs_swath_n21.nc`'s
  `TSkin` has a `valid_range` of 0 and 40000 on a short, which is now not
  used at all, as netCDF4-python does not use it, and none of its values
  is below 0, so it masked none before either. No sample states a float
  bound outside a float's range or a byte range of unsigned bytes.
  `crates/fieldglass/tests/out_of_type_attributes.rs`
  holds the findings and the values on a classic file built in the test
  and on `h5py_default_fill.h5`, against netCDF4-python, and
  `crates/fieldglass-zarr/tests/out_of_type_attributes.rs` a Zarr v2 store.

- **#2596, a fill or missing value stated as an unsigned byte on a byte read
  as unsigned by its valid range.** No sample in this plan has a byte with a
  valid range of unsigned bytes, and the editor does not show findings.
  `crates/fieldglass/tests/nug_byte_sentinel.rs` reads the raw and physical
  values, the placement of byte and `_Unsigned` 2-D latitudes with one and
  two such sentinels, and the findings on
  `netcdf_nug_byte_classic.nc` and `netcdf4_nug_byte.nc`, against
  netCDF4-python, and `crates/fieldglass/tests/out_of_type_attributes.rs`
  a `short` `_FillValue` of 255 on a classic byte.

- **#2430, a BUFR tables message of no subsets whose descriptors don't
  expand.** No sample in this plan is damaged this way, as no writer makes
  one. `the_dx_no_subsets_fuzz_seed_is_refused`
  (`crates/fieldglass-bufr/tests/local.rs`) reads the input the `scan` fuzz
  target found.

- **#2556, a GRIB grid past 67,108,864 points is a reader limit, and damage
  is found first.** No sample in this plan has a grid that large, and one
  would take a gigabyte to decode. `crates/fieldglass/tests/grid_point_limit.rs`
  rewrites committed GRIB1 and GRIB2 messages in memory: past the cap a
  session refuses them as `unsupported` in the hedged words, the validator
  reports `fieldglass.grib2.point-limit`, a short bit map, short data or a
  disagreeing count is `decode`, and exactly 67,108,864 points pass.

- **#2572, a GRIB matrix of values past 67,108,864 cells is a reader limit,
  and damage is found first.** No sample in this plan is a matrix field that
  large, and the extension draws no matrix field. The tests build each case
  in memory from the committed matrix fixtures:
  `a_matrix_past_the_cell_cap_is_a_limit_unless_its_sections_are_short`
  and `the_matrix_cell_cap_is_inclusive` in both GRIB crates, and
  `an_all_absent_bitmap_with_a_huge_matrix_is_refused_before_allocating`,
  which also checks the validator's `fieldglass.grib2.matrix-cell-limit`
  finding. `a_grib2_matrix_past_the_cell_cap_names_the_validators_finding`
  (`crates/fieldglass/tests/grid_point_limit.rs`) holds the converted
  error's `rule` and location to that finding.

- **#2607, a GRIB spectral field past T8192 or a bi-Fourier field past
  67,133,442 coefficients is a reader limit, and damage is found first.** No
  sample in this plan is that fine, and no known producer writes one. The
  tests rewrite the committed spectral and bi-Fourier fixtures in memory:
  `a_spectral_field_past_the_truncation_cap_is_a_limit_not_damage` and
  `a_bifourier_field_past_the_coefficient_cap_names_the_validators_finding`
  (`crates/fieldglass/tests/grid_point_limit.rs`) check a session's
  `unsupported` refusal and its rule against the validator's finding, and
  `the_spectral_truncation_cap_is_inclusive` in both GRIB crates decodes
  T8192 and refuses T8193.

- **#2573, an `unsupported` error names the rule it cites.** The editor
  doesn't show an error's rule. `a_grib2_refusal_past_the_cap_names_the_validators_finding`
  (`crates/fieldglass/tests/grid_point_limit.rs`) holds a session's refusal
  of a grid past the cap to the validator's finding, and the conformance case
  `grib2_rule/unsupported/decode` holds both hosts to the same `rule`.

- **#2578, a version 1 or 2 HDF5 layout message with a class those versions
  lack.** No sample in this plan is damaged this way, as no writer makes one.
  `an_hdf5_layout_class_follows_its_message_version`
  (`crates/fieldglass/tests/damaged_is_decode.rs`) patches a committed
  fixture in memory, and
  `a_version_1_or_2_layout_class_the_format_lacks_is_corrupt` and
  `a_version_1_or_2_layout_cut_short_or_chunked_without_dimensions_is_corrupt`
  (`crates/fieldglass-netcdf/src/hdf5/layout.rs`) hold the short messages.

- **#2564, a level coded missing when ranking the Vectors row's starting
  pair.** No sample in this plan has such a level.
  `crates/fieldglass/tests/level_coordinate.rs` reads GRIB1 and GRIB2 levels
  with the value coded missing as no `levelCoordinate`, which the row ranks
  as no level (#2565).

- **#2565, GRIB1 levels of types 126, 210 and the other one-value types in
  the Vectors row's ranking.** No sample in this plan has winds on an
  isobaric level in pascals. `crates/fieldglass/tests/level_coordinate.rs`
  holds `levelCoordinate` for every kind, type 210 at ECMWF and at NCEP
  included, and checks that every GRIB1 type Code Table 3 states in pascals
  is isobaric. `extension/src/test/unit/vector-pair.test.ts` ranks pressure
  pairs by nearness, and "a GRIB1 map on an isobaric level in pascals starts
  on the nearest pressure level" (`vector-any-pair.test.ts`) does it through
  the addon for type 210 from ECMWF and 126 from NCEP.

- **#2563, a damaged HDF5 layout message once listed as a virtual dataset.**
  No sample in this plan is damaged this way, as no writer makes one.
  `a_virtual_layout_class_at_message_version_3_is_damage`
  (`crates/fieldglass/tests/damaged_object_left_out.rs`) patches a committed
  fixture in memory, and
  `a_virtual_layout_at_version_3_or_cut_short_is_corrupt`
  (`crates/fieldglass-netcdf/src/hdf5/layout.rs`) holds the short message.

- **#2514, a vector pair's levels compared when a GRIB1 layer has one bound
  coded missing.** No sample in this plan has such a layer.
  `a_grib1_layer_with_one_bound_coded_missing_compares_the_other`
  (`crates/fieldglass/tests/vector_mismatch.rs`) rewrites a committed GRIB1
  message's level in memory for types 101, 108, 120 and 141, and checks the
  note and the message panel's level.

- **#2526, an HDF5 object that is no group, dataset or named datatype.** No
  sample in this plan has such a header, as no writer makes one.
  `crates/fieldglass-netcdf/tests/hdf5_object_kind.rs` patches four
  committed fixtures in memory: a root with none of the messages and a root
  dataset with no Datatype message fail the open, a child with none is left
  out as damaged, and a dataset or named datatype as the root lists nothing.

- **#2539, `verify_message` on a GRIB2 layer whose bottom value is coded
  missing.** An API check with nothing on screen, and no sample has such a
  layer. `an_unknown_second_value_leaves_the_first_surface_compared` and
  `a_stated_or_absent_second_surface_is_compared_as_before`
  (`crates/fieldglass/tests/verify_message_real_pairs.rs`) rewrite GFS
  record 107's §4 in memory and check wgrib2 and ECMWF lines against it.

- **#2534, a vector pair's levels compared when a GRIB2 first surface has its
  value coded missing beside a stated second.** No sample in this plan has
  such a layer, and none of the 208 GRIB2 files in the repository and the
  local sample set does. `a_first_surface_coded_missing_compares_a_stated_second`
  (`crates/fieldglass/tests/vector_mismatch.rs`) rewrites a committed GFS
  message's §4 in memory and checks the note.

- **#2543, `verify_message` on a GRIB1 level coded missing.** An API check
  with nothing on screen, and no sample has such a level.
  `a_grib1_level_coded_missing_reads_as_the_reader_does` and
  `an_unknown_first_value_leaves_the_second_surface_compared`
  (`crates/fieldglass/tests/verify_message_real_pairs.rs`) rewrite a
  committed GRIB1 message's level and GFS record 107's §4 in memory and
  check sidecar lines against them. `layer_bound_missing_across_editions.rs`
  pairs each edition's layer with its bottom unknown against the single level
  at its top in both `verify_message` and `vector_mismatch`.

- **#2500, a vector pair's levels compared when a second surface's value is
  coded missing.** No sample in this plan has a second surface with a type and
  a missing value. `a_second_surface_coded_missing_leaves_the_first_compared`
  (`crates/fieldglass/tests/vector_mismatch.rs`) rewrites the GFS message's
  §4 in memory for a missing scale factor, a missing value, both, and type
  255, and checks the note and the message panel's level.

- **#2482, a failed read of an HDF5 file reported as the failure.** No sample
  in this plan fails a read on cue. `crates/fieldglass/tests/hdf5_failed_read_keeps_its_kind.rs`
  fails every read of opening and decoding five committed files in turn,
  and `crates/fieldglass-grib2/tests/byte_source.rs` every read of
  validating each validator fixture.

- **#2512, a failed read while listing or grouping GRIB messages reported
  as the failure.** No sample in this plan fails a read on cue.
  `crates/fieldglass/tests/grib_failed_read_keeps_its_kind.rs` fails every
  read of listing and grouping six committed files in turn, and
  `crates/fieldglass-grib1/tests/byte_source.rs` every read of the three
  metadata questions over each GRIB1 fixture.

- **#2522, a failed read of a coordinate reported as the failure.** No
  sample in this plan fails a read on cue.
  `crates/fieldglass/tests/coordinate_failed_read_keeps_its_kind.rs` fails
  every read of placing two ICON files' §3.101 grids from their own CLAT and
  CLON, of reading every axis of a classic and a NetCDF-4 file, and of a
  Zarr store's axes and window refusal, and of attaching a grid to a
  session whose own file holds its coordinates, and opens a Zarr store whose
  coordinate chunk was never fetched.

- **#2575, the variable list naming a coordinate it could not read.** No
  sample in this plan fails a read on cue, and the extension opens a Zarr
  store with every chunk in hand. `crates/fieldglass/tests/listing_names_a_failed_read.rs`
  fails every read of listing a classic and a NetCDF-4 file and every get
  of listing a Zarr store, in turn, and lists a store before and after its
  coordinate chunks are fetched. `crates/fieldglass-wasm/tests/node/zarr.mjs`
  checks the browser module hands `notesNotRead` on.

- **#2561, the variable list naming the type a variable's values read as.**
  The editor does not show `readsAs` yet. `crates/fieldglass/tests/reads_as.rs`
  lists `_Unsigned` shorts on `netcdf_unsigned_classic.nc`,
  `netcdf4_unsigned.nc`, `goes16_abi_cmip.nc` and a Zarr v2 store, a byte
  with a valid range of unsigned bytes on a classic file built in the test,
  and plain shorts and bytes, and reads each one's values. The conformance
  case `reads_as/variables` checks that both hosts hand `readsAs` on, and
  the `reads_as/nug_byte/` and `zarr/reads_as_v2/` cases (#2632) check it
  for netCDF bytes with no `_Unsigned` whose valid range makes them
  `ubyte`, and for a Zarr store: `_Unsigned` short and byte arrays, and
  bytes with a valid range of 0 to 255, which stay `byte`.

- **#2493, an HDF5 attribute read failing as not fetched or canceled.** No
  sample in this plan fails a read on cue.
  `crates/fieldglass/tests/hdf5_failed_read_keeps_its_kind.rs` fails each
  read that an I/O error fails the open at as `not_fetched` and `canceled`
  too, over five committed files, and the two heap windows the issue names.

- **#2485, shapes, types and codecs in words in refusals.** Every one is the
  text of a refusal for a damaged or unusual file or request that no sample
  in this plan makes. Tests in the format crates and in
  `crates/fieldglass/tests` (`icon_grid_netcdf.rs`, `zarr_window.rs`,
  `display_field.rs`, `kerchunk_grib.rs`) assert the words.

- **#2470, the words for a GeoTIFF sample type Fieldglass doesn't read.**
  No committed sample is 12-bit, and the change is wording a test reads. `crates/fieldglass-geotiff/tests/arrays.rs`
  (`a_sample_type_this_crate_does_not_read_is_named_in_words`) holds each
  type's words, and `extension/src/test/unit/reasons.test.ts` the sentences
  the extension shows for them.

- **#2537, the short rows for mixed and complex GeoTIFF samples.** No manual
  check: `extension/src/test/suite/geotiff.test.ts` opens
  `hand/mixed_sample_types.tif` and `hand/complex_samples.tif` and reads each
  row and the type given apart from it.

- **#2574, the mixed and complex wording kept to a GeoTIFF.** No sample in this
  plan has a Zarr `data_type` spelled like a GeoTIFF's type.
  `extension/src/test/suite/zarr-store.test.ts` writes such a store and reads
  its list and toast, and `extension/src/test/unit/reasons.test.ts` the picker
  note.

- **#2507, a GeoTIFF image of thousands of samples per pixel listed
  quickly.** No committed sample has more than a few bands, and the change
  is speed on crafted files. `crates/fieldglass-geotiff/tests/stated_counts.rs`
  times listing the bands, leaving out alpha samples and reading every
  strip of a planar image as each grows eightfold, and reads the four fuzz
  inputs that timed out, committed in `tests/fuzz_seeds/` and the fuzz
  corpus.

- **#2519, a GeoTIFF of many images of many samples opened in proportion
  to its size.** No committed sample has more than a few images or bands,
  and the change is memory on crafted files.
  `crates/fieldglass-geotiff/tests/band_memory.rs` bounds the heap an open
  and listing take for 1, 8 and 64 images of 65,535 samples, and for the
  256-image fuzz seed committed in `tests/fuzz_seeds/` and the fuzz corpus,
  and checks the bands that keep a scale or offset of their own.

- **#2480, a Zarr folder with a link that loops back.** Links can't be
  committed portably, so the tests in
  `crates/fieldglass-napi/src/directory_store.rs` make their own, on Unix only:
  `a_directory_link_that_loops_back_is_not_listed`,
  `a_store_with_a_link_loop_lists_each_variable_once`,
  `a_link_that_does_not_loop_is_followed` and
  `a_directory_link_too_far_down_is_refused`.

- **#2460, the words for a GeoTIFF chain ended by a bad next-IFD offset.**
  No committed sample has that fault, and the change is wording a test reads.
  `crates/fieldglass-geotiff/tests/left_out.rs` holds the left-out reason to
  the finding's message for every way a chain ends.

- **#2197 and #2200, grid-relative arrows on a CF projected or WRF grid, and
  the frame of a pair that draws nothing.** No sample in this plan has an
  `x_wind`/`y_wind` pair on a projected grid, and the panel cannot ask for a
  grid-relative frame on a pair that does not state one (#2199). By eye a
  reversed arrow is all a reader could catch, and the tests check the angle.
  `crates/fieldglass/tests/grid_relative_arrows.rs` draws every placed
  mapping of `cf_projected_mappings.nc` (both `y` orders), `wrf_lambert.nc`,
  `wrf_polar.nc`, and GRIB Lambert and polar stereographic fixtures in both
  scan orders, and holds each arrow within 1° of the same wind turned to
  east and north by the test itself. The same file checks that each of the
  four ways nothing is drawn keeps the grid-relative frame, and the napi test
  `x_and_y_winds_are_drawn_along_a_lambert_grid` checks a calm pair's
  `componentFrame` through the addon.

- **#2328, `MessageInfo.displayLevel` and `displayLevelType`, and
  `MessageGroup.displayLevelType`.** The extension showed the same hPa levels
  before, converted by its own copy of the rule, and now shows the reader's.
  One thing on screen changes: a pressure surface (types 18, 100, 108) whose
  message states no value used to read "Isobaric surface (Pa)" in a row's
  Level and Level type, where the old copy left a level with no number alone,
  and now reads "Isobaric surface (hPa)". No sample has one; each is built
  by hand. Section 43's "hPa everywhere" check still covers what a reader
  sees.
  `a_level_stated_in_pascals_is_shown_in_hectopascals`
  (`crates/fieldglass/tests/message_groups.rs`) holds the two fields for
  types 18, 100 and 108, a negative scale factor, a surface with no value and
  the levels left alone, GRIB1 included, and the conformance suite holds
  both hosts to them. `a_group_states_its_level_type_as_shown_beside_it_as_stated`
  holds the group's field. `grib-groups.test.ts` checks a parcel's departure
  level and a pressure difference in the list's Details, that every level
  the list shows across three GRIB fixtures is the reader's own, and the
  message table's Level and Level type cells.

- **#2354, GRIB1 levels stated in Pa or kPa read in hPa.** No sample in
  this plan has a GRIB1 isobaric surface in pascals (type 210, or NCEP's
  126) or a layer between two isobaric levels (101). One test fixture does:
  `crates/fieldglass/tests/fixtures/message_filter.grib1` message 8, ECMWF
  type 210 at 5000 Pa, built with eccodes, which now reads 50 hPa. The
  other cases are built by hand from a committed message. `a_grib1_level_stated_in_pascals_or_kilopascals_is_shown_in_hectopascals`
  (`crates/fieldglass/tests/message_groups.rs`) holds `displayLevel` and
  `displayLevelType` for each type, at ECMWF, DWD and NCEP, and the types
  left alone (NCEP's 210, 126 at another center, 100 and 141).
  `a_grib1_group_in_pascals_or_kilopascals_reads_in_hectopascals` holds a
  group's label, level labels, numbers and order, and message 8 of
  `message_filter.grib1`, and
  `a_grib1_level_in_pascals_is_named_in_hectopascals`
  (`vector_mismatch.rs`) the wind-pair note. `grib-groups.test.ts` checks the
  list row and the level slider of a type 210 file in the editor.

- **#2364, a GRIB1 level coded missing reads as missing, and GRIB1
  pressure layers run from the highest pressure.** No sample in this plan
  has a GRIB1 level coded missing or a group of layers between two
  pressures, so both are built by hand from a committed message.
  `a_grib1_level_coded_missing_reads_as_missing_everywhere`
  (`crates/fieldglass/tests/message_groups.rs`) holds `level`,
  `displayLevel`, the group, its label and number for every single-value
  type, a code the table does not name, and a layer missing its bounds;
  `a_grib1_layer_bound_of_255_that_can_be_255_is_a_value` holds NCEP's
  255 to 0 hPa layer and the other bounds that can be 255;
  `a_level_coded_missing_reads_as_its_level_type` (`fieldglass-grib1`)
  walks every row of Code Table 3 at four centers.
  `a_grib1_level_coded_missing_is_not_compared` (`vector_mismatch.rs`)
  holds the wind-pair note. `grib1_pressure_layers_run_from_the_highest_pressure`
  and `a_grib1_layer_counted_down_runs_from_the_lowest_value` hold the
  order of 101, 121, 141, 114 and 128 layers, and
  `a_grib1_level_number_is_its_value_as_its_label_reads_it` that every
  level type's number, at four centers, is the value its label reads (a
  layer's top), in the label's order.

- **#2265, a broken GRIB or BUFR header among the bytes skipped before a
  message no longer stops the reader.** No sample has one: each is built by
  hand, and the extension doesn't show findings yet, so a screen shows only
  that the file opens. `crates/fieldglass/tests/bulletin_leading_bytes.rs`
  opens GRIB1, GRIB2 and BUFR behind one decoy, two, and a decoy after a
  heading, through `Session::open` and `Session::open_source`, and checks
  each reads as its bare message with the one repair; it also holds a decoy
  between two messages and a cut download to their old behavior. The
  conformance suite's `decoy_section_0/*` cases hold both hosts to the same.

- **#2326, `validateGrib2` reads such a file from where `open` reads it.**
  The extension doesn't call the validator, so there is nothing on screen.
  `validate_grib2_starts_where_detection_found_the_message` and
  `validate_grib2_reads_from_byte_0_where_detection_repaired_nothing_of_grib2`
  (`crates/fieldglass/tests/bulletin_leading_bytes.rs`) check that the
  validator gives a session's findings, the repair first and nothing
  `fatal`, on the decoy files and the validator's `outside_message` fixture,
  and reads from byte 0 otherwise.
  `validate_grib2_refuses_what_open_refuses_for_no_container` checks the
  `fatal` `gts.message.start` refusal on a message past the first 16 KiB and
  on a decoy before a cut message, and none on bytes with no message. The napi test
  `validate_grib2_starts_where_open_does` and the conformance suite's
  `decoy_section_0/{grib1,grib2}/validate` cases hold both hosts to the same.

- **#2336, the skipped bytes' finding names the section 0s among them, and
  a refusal of an unknown file says where detection stopped.** The
  extension doesn't show findings yet. Where it shows `open`'s refusal of a
  file, the text ends with the reason when there is more to say than that no
  container matches (#2384); nothing else on screen changes.
  `a_section_0_detection_passed_over_is_named_by_open_and_validate` and
  `many_section_0s_passed_over_are_counted_past_the_first_three`
  (`crates/fieldglass/tests/bulletin_leading_bytes.rs`) check the repair's
  words through `Session::open`, `Session::open_source` and
  `validate_grib2`, for a cut GRIB1, GRIB2 and BUFR message before each
  format. `open_and_validate_name_why_detection_found_no_container` checks
  `open`'s error and the validator's refusal give the same reason. The
  conformance suite's `decoy_section_0/*` cases hold both hosts to the
  repair's words.

- **#2279, a HEALPix ordering Fieldglass doesn't read no longer refuses the
  file at open.** No sample has a HEALPix message whose ordering is neither
  ring nor nested: each needs §3 octet 41 changed by hand. The one thing a
  screen would show is the row reason the #2103 check already covers for a
  grid point position. `a_refused_healpix_grid_reports_its_placement` and
  `a_healpix_ordering_this_build_does_not_read_leaves_the_file_open`
  (`crates/fieldglass/tests/synthesized_grids.rs`) check the placement, the
  reason and the decode refusal through `Session`, with the file's other
  messages decoding, and `validator.rs` checks the validator walks the rest
  of the message.

- **#2210, `attachGridFile`'s `readLimit` past 4 GiB.** The extension's one
  limit is 64 MiB, so no screen can reach a wrapped value. The napi tests
  `a_limit_past_four_gib_is_applied_as_given` and
  `a_limit_that_is_no_byte_count_is_refused` (`file_source.rs`) check the
  read limit, the decoded-size limit and every refused value.

- **#2260, more HDF5, Zarr, classic NetCDF and GeoTIFF version fields follow
  #1061's rule.** A change to the code an error carries, on files no sample
  has: each needs one version byte changed by hand. The one thing a screen
  shows is the note on a variable whose dimension scale has a `CLASS` in a
  newer datatype version, or is itself left out for a newer version, which
  now says "written in a version Fieldglass doesn't read" where it said
  "damaged". The `version_tests` module in
  `crates/fieldglass-netcdf/src/hdf5.rs` patches each HDF5 structure's
  version in a committed fixture, and `a_scale_whose_class_is_in_a_newer_version_is_not_called_damaged`
  (`crates/fieldglass/tests/damaged_dimension_list.rs`) checks the note
  through `Session`. The Zarr, classic NetCDF and GeoTIFF cases are
  `an_array_documents_zarr_format_follows_the_edition_rule`,
  `a_version_byte_follows_the_specification` and
  `a_directory_version_of_0_is_damaged`.

- **#2273, a variable on a string coordinate variable keeps its axis
  names.** The editor's row for such a variable shows what `Session`
  returns, and no sample has a string coordinate variable.
  `a_string_coordinate_variable_keeps_its_axis_name`
  (`crates/fieldglass/tests/damaged_dimension_list.rs`) opens the committed
  `netcdf4_string_coordinate.nc` through `Session::open` and checks the axes
  and dimensions netCDF4-python reads, with no note. The notes for a
  dimension not read are pinned by
  `a_scale_whose_class_is_past_the_cap_is_not_called_damaged`
  (`crates/fieldglass-netcdf/src/hdf5.rs`).

- **#2338, Zarr repairs as findings.** The editor shows no findings yet,
  so nothing on screen changes but a store whose root group states a
  version Fieldglass does not read, which now opens; no sample has one.
  `every_v2_repair_is_a_finding`, `every_v3_repair_is_a_finding` and
  `no_committed_store_written_by_a_writer_gives_a_finding`
  (`crates/fieldglass-zarr/tests/repair_findings.rs`) hold each repair to
  its rule, `a_zarr_stores_repairs_are_findings_through_session`
  (`crates/fieldglass/tests/findings.rs`) holds them through `Session`, and
  the `zarr/` conformance cases through both hosts.
- **#2370, Zarr findings API before 0.7.0.** Rust API, rule ids and one
  finding's `object`; the editor shows no findings yet, so nothing on
  screen changes. `a_stored_document_is_held_to_its_keys_edition`
  (`crates/fieldglass-zarr/src/metadata.rs`),
  `with_no_root_a_document_of_the_other_edition_gives_way`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`),
  `backslash_names_are_read_with_slashes` (`crates/fieldglass-zarr/src/zip.rs`)
  and the re-recorded `zarr/` conformance cases and `schema/rules.json`
  cover it.
- **#2380, `KerchunkRefs` agrees with the store walk.** Rust API only, on
  malformed reference documents. `both_readers_agree_on_each_arrays_document`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`) reads each
  case through both.
- **#2387, its group and attributes findings.** Rust API only, on the same
  documents. `both_readers_list_a_refused_group`,
  `both_readers_list_attributes_that_are_not_an_object` and
  `where_the_readers_differ`, in the same file, cover it.
- **#2402, a key with a leading or doubled `/`.** No sample or writer has
  one; each needs a reference document or store written by hand.
  `a_walk_reads_chunks_under_the_stored_prefix`,
  `both_readers_list_a_renamed_key_as_stored` and
  `both_readers_read_the_consolidated_documents`,
  `both_readers_find_a_consolidated_arrays_chunks_where_it_was_stored` and
  `both_readers_read_one_of_keys_that_name_one_node`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`) and
  `of_two_repaired_keys_for_one_node_the_first_is_read`
  (`crates/fieldglass-zarr/src/store.rs`) cover it.
- **#2415, one document that isn't JSON.** A store with one broken node now
  opens. To see it, copy a v2 store folder with two arrays, write `not json`
  into one array's `.zarray`, and open the folder: the other array draws,
  and the broken one is listed as an array Fieldglass can't read, with a
  reason saying its `.zarray` is not JSON. The rest is Rust API on
  hand-written stores: `a_zarray_that_is_not_json_leaves_its_array_out`,
  `a_zarr_json_that_is_not_json_leaves_its_node_out`,
  `a_zattrs_that_is_not_json_reads_its_node_without_attributes`,
  `a_zgroup_that_is_not_json_reads_its_group_without_attributes`,
  `both_readers_ignore_a_node_renamed_below_an_array` and
  `both_readers_read_a_root_stored_under_a_slash`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`) cover it.
- **#2467, a v3 consolidated path with a second leading `/`.** No sample or
  writer has one. `both_readers_repair_a_second_leading_slash_in_a_v3_path`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`) and
  `a_v3_leading_slash_is_no_repair` and
  `a_second_leading_slash_in_a_v3_path_is_a_repair`
  (`crates/fieldglass-zarr/src/store.rs`) cover it.
- **#2419, consolidated metadata held in about its own size.** Rust API
  only, and nothing a reader sees changes: the same arrays and findings come
  back, sooner and holding less. `the_consolidated_documents_are_held_in_about_their_size`
  (`crates/fieldglass-fetchplan/tests/kerchunk_held.rs`) holds what the first
  `arrays()` keeps to the size of the `.zmetadata`;
  `both_readers_agree_on_generated_consolidated_stores` and
  `both_readers_count_a_rule_past_the_cap`
  (`crates/fieldglass-fetchplan/tests/readers_agree.rs`) and the tests in
  `crates/fieldglass-fetchplan/src/kerchunk_documents.rs` cover the rest.
- **#2291, the rest of #2260's version fields.** No sample has any of
  these: each needs a byte or a JSON value changed by hand. The one thing a
  screen shows is the note on a variable whose dimension list names a scale
  in a newer version and is damaged too, which now says "damaged".
  `a_damaged_list_is_not_called_newer_for_what_it_also_names` and
  `a_newer_scale_wins_over_one_not_read`
  (`crates/fieldglass/tests/damaged_dimension_list.rs`) check it through
  `Session`. The rest are
  `an_index_the_read_refuses_is_left_to_it`
  (`crates/fieldglass-netcdf/tests/hdf5_unsupported_filter.rs`),
  `a_group_documents_zarr_format_follows_the_edition_rule` and
  `a_consolidated_formats_version_follows_the_rule`
  (`crates/fieldglass-zarr/tests/stores.rs`), and the
  `zarr_format_follows_the_edition_rule`, `a_missing_version_is_read_and_is_a_finding`
  and `refuses_a_header_that_is_not_blosc` unit tests in `fieldglass-zarr`.

- **#2323, a scalar or null HDF5 dataspace that states a rank is damage.**
  No sample, and no file a writer makes, has one: libhdf5 never writes it,
  and the damage is built by rewriting one byte range. What the editor shows
  is what `Session` returns. `crates/fieldglass/tests/dimensionless_dataspace_rank.rs`
  rewrites `hdf5_no_userblock_earliest.h5` and opens it through
  `Session::open`: a dataset's or a scale's dataspace leaves it out as
  unreadable metadata (#2331), a damaged `DIMENSION_LIST` dataspace leaves `v` on
  anonymous axes with the damaged-list note, and a damaged attribute
  dataspace names the attribute in `v`'s note. The decoder's rule is
  `a_scalar_or_null_dataspace_that_states_a_rank_is_damage`
  (`crates/fieldglass-netcdf/src/hdf5/dataspace.rs`), and the attribute
  note's wording `an_attribute_whose_dataspace_does_not_parse_is_named`
  (`crates/fieldglass-netcdf/src/hdf5/attribute.rs`).

- **#2340, a NetCDF-4 file that fails on one dataset names it, and HDF5
  errors for values the format does not define say so.** No sample fails
  to open this way; the damage is built by rewriting bytes, so the tests
  open the rewritten file through `Session::open`:
  `a_dataset_whose_attribute_storage_is_damaged_is_left_out` pins that the
  case it was found on now leaves the dataset out (#2403), and
  `a_dataspace_class_the_format_does_not_define_is_called_so`
  (both in `crates/fieldglass/tests/dimensionless_dataspace_rank.rs`) pins
  the reason on the dataset left out (#2331).

- **#2331, a NetCDF-4 dataset with a damaged dataspace or datatype is left
  out and the file opens.** No sample has such damage; it is built by
  rewriting bytes of `hdf5_no_userblock_earliest.h5`. What the editor shows
  is what `Session` returns: the dataset under the variables Fieldglass
  can't read, as a Zarr array whose metadata doesn't parse already is.
  `crates/fieldglass/tests/damaged_dataset_header.rs` opens each rewritten
  file through `Session::open`: eight kinds of damage to `v`'s dataspace or
  datatype leave `v` out with the reason, a damaged scale `y` leaves `v` on
  anonymous axes with a note naming `y` as left out (#2412), and four kinds of damage to an
  attribute's message, datatype or value name it in `v`'s note.

- **#2399, an HDF5 dataspace or numeric datatype the format rules out is
  damage, not valid or unsupported.** No sample has one; the damage is
  built by rewriting bytes of `hdf5_no_userblock_earliest.h5`. What the
  editor shows is what `Session` returns: the dataset under the variables
  Fieldglass can't read, with a reason that says what is wrong.
  `crates/fieldglass/tests/damaged_dataset_header.rs` opens each rewritten
  file through `Session::open`: a current extent past its maximum and six
  kinds of broken float layout leave `v` out as damaged, a zero-byte
  integer leaves `c` out, and a float attribute with its sign bit outside
  the element is named in `v`'s note. `a_valid_float_layout_or_extent_is_not_called_damaged`
  checks that a valid float Fieldglass doesn't read is still declined.
- **#2413, an HDF5 float whose bit offset or precision runs past its
  element, or whose byte-order bit 6 is set before datatype version 3, is
  read with a finding.** No sample has one; the cases are built by
  rewriting `v`'s datatype in `hdf5_no_userblock_earliest.h5`. The editor
  does not show findings, so there is nothing to see beyond `v` drawing.
  `a_float_read_past_its_offset_precision_or_bit_6_says_so` in
  `crates/fieldglass/tests/damaged_dataset_header.rs` opens each file
  through `Session::open`, reads `v` with `decode_slice`, compares the
  values with h5py's, and checks each finding.
  `an_attribute_float_read_past_its_offset_is_read_and_named` does the same
  for `hdf5_float_offset_attributes.h5`, whose `_FillValue`, `scale_factor`
  and group attributes carry the fault too.
- **#2477, findings are not kept from a walk a read failed in.** No manual
  check: a local file does not fail a read on demand.
  `crates/fieldglass-netcdf/tests/float_findings.rs` fails each read of the
  walk in turn and asks again.
- **#2488, each variable keeps its own float findings beside an object
  Fieldglass can't read.** No manual check: no sample has such an object.
  `crates/fieldglass-netcdf/tests/float_findings.rs` makes each object of
  `hdf5_float_offset_slots.h5` unreadable in turn, and group `g` of
  `hdf5_float_offset_attributes.h5`, and checks every finding that remains.
- **#2491, a NetCDF-4 variable Fieldglass doesn't read counts toward its
  unlimited dimension's length.** No manual check: what the editor lists is
  what `Session` returns, and section 46 checks that the editor offers every
  record.
  `crates/fieldglass/tests/unlimited_left_out_variable.rs` opens
  `netcdf4_unlimited_left_out_variable.nc` and
  `netcdf4_unlimited_left_out_unread_list.nc` through `Session::open` and
  the array seam, and checks every length against netCDF-C's.

- **#2412, a NetCDF-4 variable whose dataspace disagrees with its dimensions
  is listed on its own extents, never dropped.** No sample has one; each case
  is built by rewriting bytes of `hdf5_no_userblock_earliest.h5`. What the
  editor shows is what `Session` returns.
  `crates/fieldglass/tests/dataspace_rank_and_dimensions.rs` opens each
  rewritten file through `Session::open`: `v` with a lower rank is among
  the arrays no map is drawn from, `c` with a rank its chunks don't have is
  left out (#2403), a scalar scale leaves `v` on anonymous axes of 4 x 5
  with the damaged-list note, a scale of another fixed length does so with
  a note giving both lengths, a 5 x 1 scale is a dimension of 5, and a sweep of every rank in every dataspace names each
  dataset exactly once. `netcdf4_multidim_coordinate.nc` checks that
  netCDF-C's coordinates of two dimensions stay dimensions. The note naming a dimension left out for damage is
  checked in `damaged_dataset_header.rs` and `damaged_dimension_list.rs`.

- **#2403, a NetCDF-4 object whose header, attribute storage or data
  layout is damaged is left out and the file opens.** No sample has such
  damage; each case is built by rewriting bytes of a committed fixture.
  What the editor shows is what `Session` returns: the object, by its path,
  under the variables Fieldglass can't read, with a reason naming the
  damage. `crates/fieldglass/tests/damaged_object_left_out.rs` opens each
  rewritten file through `Session::open`: damage to a version-1 or
  version-2 header's framing leaves that object out and `c` keeps its
  values, a nested group whose header or links are damaged is left out
  with everything in it, a damaged root group still fails the file, damaged
  dense attribute storage leaves the dataset out under both its names, and
  seven kinds of layout that do not hold the dataset leave it out. A header
  past the 16 MiB the reader holds of one, valid or not, leaves only that
  object out as unsupported, and a
  second link to a group left out is left out too. The
  amplification bounds are in
  `crates/fieldglass-netcdf/tests/hdf5_shared_blocks.rs`
  (`headers_continuing_into_one_chunk_leave_all_but_the_first_out`,
  `damaged_headers_reading_one_chunk_are_refused_past_a_cap`).

- **#2462, a NetCDF-4 file whose HDF5 superblock is damaged fails to
  open.** No sample has a damaged superblock; each case changes one byte of
  a committed fixture. What the editor shows is the error `Session::open`
  returns. `crates/fieldglass/tests/hdf5_superblock_damage.rs` opens each
  one: a size of offsets or lengths HDF5 does not use fails a version 0, 1,
  2 or 3 superblock, any other changed byte of a version 2 or 3 superblock
  fails its checksum with the position of the superblock (0, or 512 after
  a userblock, and at 4- and 2-byte sizes as well as 8), a zero group
  B-tree K fails a version 0 or 1 superblock, an empty file's included, and
  a damaged superblock extension fails on its header's checksum. The same
  test opens each fixture whole first.

- **#2489 and #2472, an HDF5 object past a reader limit is unsupported, not
  damaged, and a stated size may be either.** No sample reaches one of
  these limits; each case is built by rewriting a committed fixture. What
  the editor shows is the left-out reason `Session` returns.
  `crates/fieldglass/tests/damaged_object_left_out.rs` opens each through
  `Session::open`: a header over 5,000 chunks
  (`a_header_of_more_chunks_than_this_reader_follows_is_not_called_damage`)
  and one of 65,537 messages, version 2
  (`a_header_of_more_messages_than_this_reader_holds_is_not_called_damage`)
  or version 1
  (`a_version_1_header_of_more_messages_than_its_count_states_is_not_called_damage`),
  leave their object out as unsupported, a dimension scale past a limit
  leaves its variable's dimension not read
  (`a_scale_whose_attribute_storage_is_past_a_limit_is_a_dimension_not_read`),
  a B-tree or fractal heap header past a limit with a stale checksum is
  damage (`a_dense_store_header_past_a_limit_that_fails_its_checksum_is_damage`),
  a group whose links sit in a deflate-filtered heap lists all 40 and is
  left out as damaged when a filter byte changes under the checksum
  (`a_filtered_link_heap_lists_every_link_and_its_checksum_covers_the_filter`), a dataset's dense attributes and
  a nested group's links whose B-tree node is past 1 MiB leave the dataset
  or the group out as unsupported, and failed headers past 64 MiB are
  refused as damage when a damaged header is read before the bound is
  met, and as may be fine when five headers past the limit meet it first
  (`past_the_bound_damage_read_before_it_decides_the_refusal`). The other
  limits are unit tests in `crates/fieldglass-netcdf/src/hdf5/heap.rs`,
  `group.rs`, `attribute.rs` and `object_header.rs`, each with `a_limit` in
  its name.
  The hedged wording of the string attribute budgets is pinned in
  `crates/fieldglass/tests/string_attribute_budget.rs`.

- **#2494, an HDF5 file whose bytes change while it is read is not read as
  a mix of the two versions.** It needs a source that changes between
  requests, which no sample or host in this plan is.
  `crates/fieldglass/tests/hdf5_source_rewritten_mid_read.rs` opens
  committed fixtures through `Session::open_source` with a source that
  rewrites one structure after its first read: a version 2 or 3
  superblock's root and extension addresses (`hdf5_sohm.h5`, and
  `hdf5_userblock_latest.h5` after its userblock) are the ones its checksum
  covered, and a version 2 object header and a filtered fractal heap header
  that change between their two reads are left out as damaged.

- **#2540, a version 0 or 1 superblock's B-tree K values are read once.**
  A request count and a source that changes between requests are not
  visible in the extension. `the_k_values_cost_no_request_of_their_own`
  (`crates/fieldglass-netcdf/src/hdf5.rs`) holds an open of
  `hdf5_btree_k_sb1.h5` to no read of the K values beyond the probe's, and
  `crates/fieldglass/tests/hdf5_source_rewritten_mid_read.rs` zeroes a group
  K in every read after the probe's and requires the clean file's answer.

- **#2552, a version 0 or 1 superblock's root entry is read with the
  superblock.** A request count and a source that changes between requests
  are not visible in the extension. `the_root_entry_costs_no_request_of_its_own`
  (`crates/fieldglass-netcdf/src/hdf5.rs`) holds an open of
  `hdf5_no_userblock_earliest.h5` (version 0) and `hdf5_btree_k_sb1.h5`
  (version 1) to no read of the root address beyond the probe's and to one
  signature check each for the root and the K values,
  `an_open_reads_the_superblock_from_the_first_window` holds a version 2 or
  3 open to the first 64-byte read alone, and
  `crates/fieldglass/tests/hdf5_source_rewritten_mid_read.rs` makes the root
  address undefined in every read after the probe's and requires the clean
  file's answer.

- **#2271 and #2286, a GRIB2 error's `byteOffset` is where its finding
  starts.** A byte offset is a number in an error's location; the extension
  shows no difference a person could check by eye. The samples open, so none
  is refused. `every_refusal_is_the_validators_fatal_finding`
  (`crates/fieldglass/tests/refusal_is_its_finding.rs`) opens and decodes
  every committed GRIB2 fixture through `Session` and holds
  `Finding::refused` of each refusal to the `validate_grib2` finding for the
  same message and rule, whole location included;
  `padding_before_the_end_marker_is_refused_at_its_section_number` pins the
  case the issues were found on. The conformance case `error/decode` records
  the offset both hosts give. A classic NetCDF header that fails on a
  variable is built by hand in
  `crates/fieldglass/tests/classic_header_names_the_variable.rs`, opened
  through `Session::open`, and its error's variable and byte are pinned.

- **#2375, an error in a kerchunk chunk's GRIB message places nothing in a
  GRIB message.** Library only: the extension opens no kerchunk reference,
  and the samples hold none that is damaged. The damage is built by
  rewriting bytes behind 1000 bytes of padding, so
  `a_refusal_in_a_chunk_places_nothing_in_a_grib_message`
  (`crates/fieldglass/tests/kerchunk_grib.rs`) reads a GRIB1 and a GRIB2
  chunk through `Session::open_store` and pins the error's location (the
  variable, and no message, section, template or byte), its words (the
  place in the message, the chunk's key, and the reference's object and
  offset) and the location of `Finding::refused`.

- **#2398, `RangeOrigin`, and the two refusals of a grid a GRIB decoder
  gave.** Library only: no shipped host answers `range_origin`, and only a
  third-party `GribDecode` reaches the two refusals.
  `a_reference_says_which_bytes_of_which_object_it_reads`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`) pins the
  object, offset and length `KerchunkObjects` gives for a range and for a
  whole object. `a_refusal_of_what_the_decoder_gave_names_the_chunk`
  (`crates/fieldglass-zarr/tests/grib_codec.rs`) pins the words of both
  refusals with and without an origin, and `the_place_moves_into_the_words`
  (`crates/fieldglass-zarr/src/grib.rs`) the words for a whole object.

- **#2198 and #2251, the Vectors row starting on winds at the map's time and
  nearest its level.** The samples have one forecast step, so a manual pass
  could not see a wrong step. The Electron tests in
  `extension/src/test/suite/vector-any-pair.test.ts` build files with two
  forecast steps, with three levels, and with winds at another time only, and
  open `uv_steps.grib2`, a GFS file's shape over f000 and f024 with its
  boundary-layer winds and momentum flux. They check the pair the row starts
  on, the arrows drawn, and the row's note.

- **#2004, GRIB2 rules, `validate_grib2` and GRIB2 findings.** Library only:
  the extension does not call `findings()` or `validate_grib2` yet, and a
  refused file shows the same error as before, now with a `rule` key the
  extension does not read. `crates/fieldglass-grib2/tests/validator.rs`
  checks every rule against a committed fixture and eccodes' `grib_dump -O`,
  and the conformance case `grib2_rule/0/decode` holds both hosts to the
  thrown error's `rule`.

- **#2267, the validation budget and `validateGrib2Async`.** Library only,
  like #2004: the extension calls neither. `crates/fieldglass-grib2/tests/validator.rs`
  validates the issue's 1,528-byte reproduction (`validation_budget.grib2`)
  and pins the budget's size, how a field is counted, and the placement check
  past it; `crates/fieldglass/tests/cancel.rs` counts the check between
  fields; the conformance case `validator/validation_budget/validate` holds
  both hosts to the finding; `extension/src/test/suite/async-variants.test.ts`
  and `crates/fieldglass-wasm/tests/node/conformance.mjs` hold each host's
  `validateGrib2Async` to `validateGrib2`, to the bytes as they were when it
  was called, and to an abort's reason.

- **#2314, complex fields checked by their groups when validating.** Library
  only, like #2267: the extension does not validate. `crates/fieldglass-grib2/tests/validator.rs`
  validates the GFS ice-pellet forecast (`gfs_cicep_f000_f099.grib2`) whole
  and finds a broken field in it, and keeps `validation_budget_decoded.grib2`
  at the budget; `reader.rs`'s `budget_tests` check every committed GRIB2
  file without the values and decoded whole, with the same findings, and
  `ds.rs` checks the group check against the decode on 20,000 crafted fields.

- **#2312, a shared Section 3's list checked once when validating.** Library
  only, like #2267: the extension does not validate. `reader.rs`'s
  `budget_tests` count the walks of a reduced grid's list (one for six fields
  over one Section 3, two for two messages, one for an area cut of a reduced
  Gaussian grid), and the corpus sweep in `tests/validator.rs` pins every
  committed file's findings.

- **#1997, BUFR through `Session`, the Node addon and `@fieldglass/wasm/full`.**
  API only: the extension has no BUFR page yet (#1998), so a BUFR file still
  opens nowhere in VS Code. `crates/fieldglass/tests/bufr_session.rs` checks
  every report and every point of the reader's fixtures against the
  `.values.json` eccodes 2.48 wrote, the conformance suite's `bufr/` cases
  hold the addon's `conformance_host` and the full entry's
  `tests/node/conformance.mjs` to one answer, and the default entry's run
  checks it carries none of it.

- **#1085, the `*Async` calls of the Node addon and the npm package.** API
  only. The extension now draws through the addon's twins, and section 2 runs
  that path by eye: the drawing, Cancel and the status bar behave as before.
  The new surface is checked by tests: the addon's twins by
  `extension/src/test/suite/async-variants.test.ts` (the host's thread kept
  free, parity with each synchronous call, refusals, an aborted signal, an
  abort mid-draw, `close()` during a call), the extension's use of them by
  `off-thread.test.ts`, and the browser module's by the `*Async` block of
  `tests/node/conformance.mjs` and by `tests/node/zarr.mjs`. The BUFR page
  reads and draws through the twins too, and section 39 runs it by eye;
  `bufr-page-async.test.ts` covers a page closed while it reads.

- **#2288, `close()` lets an `*Async` call already made finish, and
  `abortCalls()`.** API only: the extension's queue never calls
  `abortCalls`, and its use of `close()` is unchanged, which section 2 and
  `off-thread.test.ts` cover. `extension/src/test/suite/async-variants.test.ts`
  holds the addon to the rule (a call made before `close()` draws its map, one
  made after rejects with `closed`) and `abortCalls` to it (eight calls, more
  than the pool has threads, all reject with the reason within about 150 ms of
  a 1.2 s map; no reason is an `AbortError`; the first abort wins; the handle
  draws afterwards; either order with `close()`). The `*Async` block of
  `tests/node/conformance.mjs` holds the browser module to the same cases,
  with a `close()` in the same turn as the call.

- **#2356, a value a signal throws as an `*Async` call starts rejects the
  call.** API only: the extension passes a real `AbortSignal`, which throws
  none of these. `extension/src/test/suite/async-signal-start.test.ts` holds
  the addon to it (an `addEventListener` that throws a number, a string, an
  `Error`, an object whose `toString` throws, `undefined` or `null`, a getter
  that throws or stops returning a function, an `aborted` or `reason` getter
  read for the already-aborted check, and an `addEventListener` that aborts
  the signal and calls the listener before it returns, and a
  `removeEventListener` that throws as the call settles, which used to end
  the Node process), and the `*Async` block of `tests/node/conformance.mjs`
  holds the browser module to the same cases.

- **#2201, one `Session` operation for arrows, and `vectorsLonLat` in the
  browser module.** The extension's arrows go through the new checks but
  draw as before, and section 29 runs them by eye. The browser module has no
  page that draws arrows. The checks, the frame and the pairing are tested by
  `crates/fieldglass/tests/vectors_lonlat.rs` (an `x_wind` pair turned by the
  Lambert convergence angle, refusals, the override) and by the suite's
  `vectors` cases, which the Node addon's runner and
  `tests/node/conformance.mjs` both replay.

- **#2144, `wrong_addressing` errors name the JavaScript call.** API only: the
  extension never shows this error's text, since it asks `addressing` first.
  The conformance suite records each case's `called` and `instead` and both
  runners compare them, both runners check that each name is a method on
  their `Handle`, and `one-handle.test.ts` checks it through the built addon.

- **#1077, library examples and docs.rs badges.** Library only: nothing in the
  extension changes. `crates/fieldglass/tests/examples.rs` runs each example
  over its committed fixture, and a nightly `cargo doc` with `--cfg docsrs`
  shows the "Available on crate feature" badges.
- **#1071, `findMessages` and `variable`.** They are API only: the extension
  calls neither, and nothing in its UI changes. `tests/find_by_name.rs` checks
  them on committed fixtures against what `grib_ls -w` keeps, and the
  conformance suite's `find_messages` and `variable` cases replay them through
  the napi addon and the browser package.
- **#2292, `messageGroups`.** API only: the extension does not call it
  until its list and sliders (#2293), and nothing in its UI changes.
  `tests/message_groups.rs` checks the groups of a committed GFS cut against
  the WMO codes and cfgrib's split, and changes each code the rule compares
  in a real message to show it keeps two messages apart; the conformance
  suite's `message_groups` cases replay it through the napi addon and the
  browser package.
- **#2003, `Session::findings` and `fieldglass::rules()`.** API only: neither
  host binds them yet and the extension shows nothing new. `tests/findings.rs`
  holds each GeoTIFF finding to the problem `fieldglass-geotiff` reports on its
  hand-built fixtures, and the conformance suite records the `findings` cases.
  The manual check arrives with the extension's findings panel (#1971).
- **#2053, the filter's `typeOfLevel`, `level` and `step` follow eccodes.**
  API only, as #1071 is. `level_type_of_level_and_step_keep_what_grib_ls_keeps`
  in `tests/find_by_name.rs` replays the `grib_ls -w` clauses recorded on the
  committed `message_filter` fixtures, the `typeOfLevel` table is checked
  against eccodes for every surface type, and the conformance suite's
  `message_filter` cases replay them through both hosts.
- **#2055, `LeftOutCause` is `#[non_exhaustive]`.** Rust API only: nothing
  on the wire or in the extension changes. `every_core_code_has_a_wire_code_of_its_own`
  in `crates/fieldglass/src/session.rs` checks that every code core lists
  crosses to the wire as itself.
- **#2468, three more `LeftOutCause` variants are `#[non_exhaustive]`.** Rust
  API only: nothing on the wire or in the extension changes. The build is the
  check, since every construction site in the workspace goes through the new
  constructors, and the napi characterization golden and the conformance
  suite pass unchanged.
- **#2065, kerchunk's `grib` codec.** Library only: neither host opens a
  kerchunk reference, so nothing in the extension changes. `tests/kerchunk_grib.rs`
  in `crates/fieldglass` opens kerchunk 0.2.10's own references through
  `Session::open_store` and checks every value against `Session::open` over
  the GRIB and against kerchunk's own decode, and each refusal by name.
- **#2082, `ALL` constants are slices.** Rust API only: nothing on the wire
  or in the extension changes. A `const _` check beside each constant, and in
  the `option_vocabulary!` macro, bounds `T::ALL` to the exact type
  `&'static [E]`, so it fails to compile if one goes back to an array.
- **#1193, `rangeRefusal` in the conformance suite's errors.** The suite and
  its runners only: nothing in the extension changes. The three
  `error/invalid_option_range/*` cases replay an inverted color range through
  the Rust runner, the napi addon (`render`) and the browser package, and the
  new `range-hosts` CI job runs `range_hosts.mjs` on the built addon and bundle.
- **#2059, `fieldglass-netcdf` groups, storage and fetch plans.** Rust API
  only: no host calls them, and nothing on the wire or in the extension
  changes. `crates/fieldglass-netcdf/tests/groups_storage_plans.rs` checks
  them on `netcdf4_group_layouts.nc` against what netCDF4-python and h5py
  read back, and `a_fetch_plan_is_the_batch_the_read_fetches` in
  `tests/region_reads.rs` checks every plan in the NetCDF corpus against the
  batch the read prefetches.
- **#1871 and #1984, cited by the #1985 entries.** #1871 is the rule that a
  host handles a placement value it doesn't know, and #1984 is the epic the
  ICON work belongs to; neither changes what a user sees beyond section 12.
- **#1987, cited by the #420 and #1988 entries.** It is the extension's
  Choose Grid File…, covered by section 34. Section 17 covers what #420
  changes in the extension.
- **#2131, Cancel leaves nothing of another field on the map.** Hitting
  Cancel inside the moment the arrows, contours or zonal average are being
  drawn depends on the machine's speed, so a manual check would pass or fail
  by timing. `extension/src/test/suite/canceled-overlays.test.ts` holds each
  request until Cancel is pressed, and checks the panel and the exported PNG
  after each of the three arrow paths, the contours, the zonal average, a
  cell's line plot and an unticked map layer, and that a canceled redraw of the same field keeps them.
- **#1988, an ICON grid NetCDF file as the coordinates.** API only until
  #1987: the extension has no way yet to hand a file to `attachGrid`.
  `tests/icon_grid_netcdf.rs` places a synthetic grid's field from its grid
  file and checks the centers against its CLAT and CLON to within their 16-bit
  packing, counts the bytes read (the header, `clat` and `clon`, nothing
  else), and covers each refusal. The conformance suite's `icon_grid_file`
  subject and three `attach_grid/grid_file_*` cases replay it through the
  napi addon and the browser package. The real ICON-D2 grid file is checked
  by the ignored `the_real_d2_grid_file_agrees_with_dwds_clat_and_clon`.
- **#1967, the placement refusal of a reduced grid over part of a circle.**
  The extension never asks to map a grid that is not placed: it offers only
  the source view and lists the map controls under "Not available for this
  grid", as in 0.6.2. The new wording reaches a host that asks anyway, such as
  the npm package. `a_reduced_grid_over_part_of_a_circle_is_refused_as_not_yet_placed`
  in `crates/fieldglass/tests/non_finite_geometry.rs` holds the text and the
  `unsupported` code at render, probe, overlay, contours, arrows, long CSV and
  warp, for each of the four reduced arms and the N32 ending at 354.375°.
- **#1659, names in refusals quoted as typed.** The wording reaches the
  extension only for a name that is not plain ASCII, which no fixture of a
  manual pass has. `quoted_writes_a_decomposed_name_as_typed` in
  `crates/fieldglass-core/src/error.rs`,
  `an_array_asked_for_by_a_decomposed_name_is_quoted_as_typed` in
  `crates/fieldglass-zarr/src/store.rs` and the NFD check in
  `crates/fieldglass-wasm/tests/node/zarr.mjs` hold it.
- **#1171, the `not_fetched` code.** Only a store opened in the browser
  package from objects a page fetched can be short of keys; the extension
  opens a whole folder, which answers every key. `tests/structured_errors.rs`
  reads a store short of chunks, fetches the keys the error names and reads
  again, and `crates/fieldglass-wasm/tests/node/zarr.mjs` does the same
  through the built package. The fields a thrown error carries in both hosts
  (`location`, `help`, `cause`) are covered by
  `extension/src/test/suite/structured-errors.test.ts` and the browser
  conformance run.
- **#1809, the page scripts as bundled modules.** Nothing a user sees is
  meant to change, and every other section of this plan opens the render
  panel or the file page, so it runs the bundled scripts from the installed
  `.vsix`. A missing or broken bundle shows there as a panel that never
  draws. The whole Electron suite runs both pages' scripts, and
  `extension/src/test/suite/page-scripts.test.ts` holds the CSP, the one
  nonce'd script per page, the JSON data block and the `localResourceRoots`.
  The packaged smoke test opens a render panel from the built `.vsix`.
- **#1810, an answer meant for the render panel before a tab switch.** It
  shows only when an answer is still on its way across the switch and lands
  after the panel's next request of its kind, which a person cannot time on a
  fixture that answers in milliseconds. `request-channels.test.ts` holds a
  probe answer and a playback frame's answers back across `hideShow` and
  delivers them to the page loaded again; both failed before the fix.
  `test/unit/channels.test.ts` holds the tracker itself, and the existing
  panel tests (`probe-seq`, `animation`, `export-png-state`, `kept-picture`
  and the rest of the Electron suite) hold the rest of the panel's behavior
  unchanged.
- **#1974, `Format` detects TIFF and BUFR.** Nothing reads either yet, and
  the addon's `detectBytes` still answers `unknown` for both, so the extension
  shows a TIFF or BUFR file's first bytes as it did before. The detection rules
  are covered by the `detect` tests in `crates/fieldglass-core/src/detect.rs`,
  the refusal by `crates/fieldglass/tests/detected_without_a_reader.rs`, and
  the addon's token by `format_token_tests` in `crates/fieldglass-napi`. The
  GeoTIFF and BUFR readers bring their own checks.
- **#1970, Zarr metadata that breaks the spec.** The malformed stores are
  ones no tool writes, so there is nothing to open by hand.
  `crates/fieldglass-zarr/tests/silent_metadata.rs` opens each through the
  real store: attributes that are not an object in both editions, a
  consolidated v2 key with leading slashes (the array opens and its plan
  fetches `v/0.0`), a collision once they are dropped, a v2 `order`, `shuffle`
  `elementsize` or v3 `bytes` `endian` of the wrong type, and a bare `shuffle`
  over float64. `crates/fieldglass/tests/zarr_attributes_not_an_object.rs`
  checks the not-dated and placed-by-name notes through `Session`, and the
  `index_location` check is in `shard.rs`.
- **#1966, `ColormapKind` and other core enums are `#[non_exhaustive]`.** A
  Rust API change with no behavior to see. The shader host now transforms
  values through `ScaleMode::transform`.
  `the_shader_arithmetic_matches_the_cpu_painter` in
  `crates/fieldglass/tests/decode_and_color.rs` holds the shader to the CPU
  painter, and `transform_is_the_rule_scale_position_rebases` in core holds
  the transform to `scale_position`.
- **#1824, `fieldglass_zarr::Codec` and the other crates' growing enums are
  `#[non_exhaustive]`.** An attribute on Rust types, with no behavior to see.
  The build is the check: every match in the workspace compiles, and the
  eccodes oracle tests in `fieldglass-grib1` and `fieldglass-grib2` panic on a
  template they have no arm for rather than skip it.
- **#1968, four renamed Rust names.** A rename of `normalize_lon`,
  `Palette::normalize`, `SpatialIndex::center` and
  `SeamSplit::Meridian { center_deg }` that no host surface shows. The
  compiler checks every caller, and `cargo semver-checks` lists these four
  among the `fieldglass-core` breaks.
- **#1833, `Codec::FixedScaleOffset`.** A Zarr v2 `fixedscaleoffset` filter
  is now listed in the Rust `CodecChain::steps()`, which no host surface
  shows, and the decoded values do not change. `tests/fixedscaleoffset.rs` in
  `fieldglass-zarr` checks the listed steps and the chain rebuilt from them on
  every fixture, and `every_array_reads_what_zarr_python_reads` still holds
  the values bit for bit to zarr-python's.
- **#1683, three new conformance operations and the `#[non_exhaustive]`
  conformance types.** The `conformance` feature is a test harness, with no
  behavior to see in the extension or the npm package.
  `every_api_type_follows_the_rules` in `crates/fieldglass/tests/api_rules.rs`
  holds the six types to the attribute. The 68 `axisValues`, `messageListing`
  and `vectorMismatch` cases in `conformance/suite.json` run through
  `crates/fieldglass/tests/conformance.rs`, `fieldglass-napi`'s
  `conformance_host` and the browser runner `conformance.mjs`, which skips
  `axisValues`.
- **#1061, `unsupported` for a section Fieldglass doesn't read.** Mostly a
  change to the code a thrown error carries, which the extension does not
  show: it prints the error's `.message`, whose prefix changed: every
  `unsupported` error now starts `unsupported:` where it said `unsupported
  section:` (#2057), and an error that moved between kinds starts
  `parse error:` where it said `unsupported section:`, or the other way
  round. Two things do show. The
  extension branches on `unsupported` for a variable with a dimension of
  length 0, so a compare whose other variable has such a dimension, and whose
  failure is a filter or layout Fieldglass doesn't read, now says "nothing to
  draw" instead of "render failed". And an HDF5 file holding a null-dataspace
  dataset, which failed to open, now opens and names that dataset as stored
  in a way Fieldglass doesn't read yet. Neither has a committed fixture, so
  neither is a manual step. The code is covered by
  `a_template_fieldglass_does_not_read_is_unsupported` and
  `a_damaged_compressed_data_section_is_decode` in
  `crates/fieldglass/tests/structured_errors.rs`, by
  `decode_tells_an_unread_template_from_a_damaged_section` in
  `crates/fieldglass-napi/src/handle.rs`, and by the conformance case
  `error/unsupported_template`, which both hosts replay. The JPEG 2000 levels
  are covered by `a_codestream_the_codec_does_not_decode_is_unsupported_at_every_level`
  and `a_codestream_past_the_sample_limit_is_unsupported_at_every_level` in
  `crates/fieldglass/tests/display_field.rs`, and the HDF5 moves by the
  `..._is_unsupported_and_an_undefined_..._is_corrupt` tests in
  `crates/fieldglass-netcdf/src/hdf5`.
- **#1061, a value the format doesn't define is `decode`.** Again a change
  to the code an error carries, which the extension does not show. Its
  `.message` now starts `parse error:` and says whether the value is
  reserved, coded missing or for local use. Two things do show, and no
  committed fixture has either, so neither is a manual step: an HDF5 dataset
  with a datatype of a reserved class (12 to 15) is still listed as one
  Fieldglass can't read, now with a reason saying the class is reserved
  (#2331), and a GRIB2 complex-packed field whose group splitting method is
  coded missing now draws.
  `crates/fieldglass/tests/damaged_is_decode.rs` patches one value of a
  committed GRIB1, GRIB2, Zarr or HDF5 fixture at a time and reads it
  through `Session`; the reader unit tests cover every value range.
- **#1061, template numbers and newer tables editions are `unsupported`.**
  A change to the code an error carries and to a HEALPix placement value.
  No committed fixture has a grid template Fieldglass doesn't read, a
  reserved value under a newer master tables version, or a local-use HEALPix
  ordering, so none is a manual step. `damaged_is_decode.rs` patches them
  into committed fixtures and reads them through `Session`.
- **#2156, the known tables edition is version 37.** The same change to an
  error's code, now at version 37 rather than 35, and version 0 counted as
  unknown. The two committed ECMWF AIFS fixtures state version 36 and hold
  no reserved value, so nothing a user sees changes.
  `every_reserved_value_follows_the_wmo_snapshot` in `damaged_is_decode.rs`
  reads every value of the ten tables through the decoder under versions 0,
  1, 37, 38, 254 and 255 against the WMO snapshot.
- **#2155, a GRIB message packed 33 to 64 bits wide is `unsupported`.**
  A change to the code an error carries, which the extension does not show,
  and a matrix of values with 0 bits per value, which the extension does not
  draw. No encoder writes a message over 32 bits, so no committed fixture
  has one. `crates/fieldglass/tests/wide_packing_is_unsupported.rs` patches
  each width into a committed GRIB1 or GRIB2 fixture and reads it through
  `Session`, `matrix_decodes_agree_across_editions.rs` reads a 0-bit matrix
  in both editions, and the conformance suite's `error_class/*` cases hold
  both hosts to the codes #1061 and #2155 set.

- **#1684, one `forecast_hours` contract.** The extension shows the
  `forecast` text, which does not change, and reads no `forecastHours`.
  `crates/fieldglass/tests/forecast_hours_contract.rs` holds the number in
  both editions through `Session::message`, against every GRIB2 fixture's
  eccodes `forecastTime`, and the conformance suite's `lead_hours/*` cases
  hold each host to it. `subCentreCode` is pinned by
  `crates/fieldglass/tests/unknown_codes.rs` and
  `extension/src/test/suite/api-wire.test.ts`.
- **#1076, the format crates publish only their readers and data model.**
  Rust API only: nothing a user sees changes, and the extension and npm
  package reach the crates through `fieldglass`. The `InternalApi`
  compile-fail doctests in each format crate's `lib.rs` hold what is
  internal, `tests/crate-independence` reads every format through the public
  API alone, and the whole suite passes over the accessors.
- **#2085, the internals #1076 left public are hidden.** Rust API only, as
  #1076 is: the hidden items keep working for the crates that use them, and
  nothing a user sees changes. The `InternalApi` doctests in
  `fieldglass-netcdf`'s `lib.rs` hold `Hdf5Probe`'s private fields and its
  missing `Default`, and the format crates' suites pass over the new getters.

- **The `fieldglass-geotiff` crate** (#1976). It reads a TIFF's structure and
  nothing in the extension or the npm package calls it yet, so there is
  nothing to open or look at. `crates/fieldglass-geotiff/tests/gdal_oracle.rs`
  compares its reading of twenty-two GDAL-written layouts with `gdalinfo -json`
  and GDAL's block offsets, and `tests/malformed.rs` holds each refusal and
  each fault it reads past. The manual check arrives with the extension
  wiring (#1980).

- **`fieldglass-geotiff` decodes strips and tiles** (#1977). Nothing outside
  the crate calls the decode yet either. `tests/decode.rs` compares every
  sample of the nineteen data fixtures and two hand-built files with what
  GDAL reads, and holds the
  edge tiles, planar blocks, sparse blocks, the imagery refusals and each
  stream that decodes past or short of its block. The manual check arrives
  with the extension wiring (#1980).

- **A grid with a single row or column offers no contours or arrows** (#1986).
  No fixture in the tree is one, so this has no manual check.
  `tests/lookup_without_topology.rs` holds `GridSupport::of` and the contour and
  arrow operations to the same answer on one-row and one-column lat/lon and
  lookup grids and on a 4 x 3 lookup. When a NetCDF slice on a length-1 axis or
  ICON (#420) opens, check that the Contours and Arrows toggles read "not
  available" with the reason, and that the MiRS swath and RTOFS files still
  offer both. A one-row or one-column lat/lon grid also writes a data row per point in the long CSV.

- **`fieldglass-geotiff` reads the GeoKeys and places the image** (#1979).
  Nothing outside the crate calls the placement yet. `tests/crs_placement.rs`
  places thirty GDAL-written files, CHIRPS, a PRISM grid and UTM and Web
  Mercator crops among them, where `gdaltransform` puts their corner and
  middle pixels, and holds each refusal's kind and the CRS it names;
  `tests/geokeys.rs` holds the damaged and unsupported key directories, units
  and prime meridians on files built key by key. A CF mapping whose latitude
  parameters are past a pole, now shown without a map, is held by
  `a_parameter_latitude_past_a_pole_is_invalid` in `fieldglass-core`'s
  `projection/crs.rs`. The manual check arrives with the extension wiring
  (#1980).

- **The `fieldglass-bufr` crate and its WMO tables** (#1993). Only tables
  and lookups so far, and nothing outside the crate calls them, so there is
  nothing to open. `crates/fieldglass-bufr/tests/wmo_tables.rs` checks every
  Table B element (decode, name and unit) and Table D sequence at every
  master table version, the version each master table version is read with,
  and the Table C operators, and `tests/code_flag_tables.rs` checks every
  code and flag table entry, against the oracle
  `tools/gen_wmo_bufr_tables.py` writes from the pinned WMO and eccodes
  sources. The manual check arrives with the extension's BUFR page (#1998).

- **`fieldglass-bufr` lists a file's messages and expands their descriptors**
  (#1994). Nothing outside the crate calls the reader yet, so there is
  nothing to open. `crates/fieldglass-bufr/tests/reader.rs` holds the header
  keys and expanded descriptors of DWD SYNOP and TEMP messages, ECMWF cyclone
  tracks and a hand-built edition 3 message against eccodes 2.34.1, and
  `tests/hostile.rs` holds the refusals and limits on messages built byte by
  byte. The manual check arrives with the extension's BUFR page (#1998).

- **`fieldglass-bufr` decodes the data of uncompressed messages** (#1995).
  Nothing outside the crate calls the decoder yet, so there is nothing to
  open. `crates/fieldglass-bufr/tests/decode.rs` holds every value of a DWD
  TEMP message, the ECMWF cyclone tracks and hand-built messages for each
  operator and replication kind against eccodes, and `tests/hostile.rs` the
  refusals and decode limits. The manual check arrives with the extension's
  BUFR page (#1998).

- **`fieldglass-bufr` decodes compressed messages** (#1996). Nothing outside
  the crate calls the decoder yet, so there is nothing to open.
  `crates/fieldglass-bufr/tests/decode.rs` holds every value of an ECMWF
  ensemble cyclone track, a compressed SYNOP of 13 stations and hand-built
  compressed messages against eccodes, BUFRLIB's reading for 2 03, and the
  refusal of subsets that disagree on a replication count; `tests/hostile.rs`
  holds the truncation, bound and linear-time cases. The manual check
  arrives with the extension's BUFR page (#1998).

- **`fieldglass-bufr` reads local tables** (#2054). Nothing outside the
  crate calls the reader yet, so there is nothing to open.
  `crates/fieldglass-bufr/tests/local.rs` holds every value of the DWD SYNOP
  with DWD's local table, ECMWF messages with ECMWF's, and NCEP data
  messages read with the file's own DX tables, against eccodes, plus
  hand-built tables messages and the refusals that name a missing local
  table; `tests/local_tables.rs` checks every bundled key against eccodes'
  definitions. The manual check arrives with the extension's BUFR page
  (#1998).

- **#2243, a BUFR file whose own tables define an empty sequence.** Only a
  crafted file replicates an empty sequence by a huge count, and no sample
  in this plan has one; a real file reads as before.
  `crates/fieldglass-bufr/tests/local.rs` builds each case, a compressed
  count of 2^63 for every delayed factor, nested delayed repetitions and
  replications, fixed replications, and `expanded_descriptors` on a sequence
  tree, and checks each is refused within a second. The fuzz seed
  `empty_sequence.bufr` keeps the inputs.

- **#2246, a BUFR element a file's tables make more than 64 bits wide.**
  Only a hand-built DX tables message has one, and no fixture of a manual
  pass does. `crates/fieldglass-bufr/tests/local.rs` builds a code table, a
  flag table, 0 31 031 and the replication factor 0 31 001 at 100 bits, each
  refused as unsupported naming the element in the listing and the subset
  read, and reads each at 64 bits. The fuzz seed `wide_element.bufr` keeps
  the inputs.

- **#2289, BUFR messages sharing one costly descriptor list.** Only a
  hand-built DX tables message makes a list cost millions of visits, and no
  fixture of a manual pass has one; a real file reads as before, a little
  faster. `crates/fieldglass-bufr/tests/local.rs` builds 20 messages naming
  two such lists and checks that listing and reading them all costs less
  than four times opening the file, that messages past the file's budget are
  refused at once with the scan's refusal, that messages the scan didn't
  expand share what it left, and that a shared refusal names each message's
  own local table.

- **A chunk B-tree read once per node** (#2126). Only a damaged or
  hand-built index has a node named twice or at the wrong level, and no
  fixture of a manual pass has one; a valid file reads as before.
  `crates/fieldglass-netcdf/tests/hdf5_chunk_records.rs` builds each case
  from `hdf5_duplicate_chunk_records.h5`: a root that names itself and a leaf
  at the wrong level are refused naming both levels, and a tree of five
  shared nodes reads `[7]` with each node read once. The fuzz seed
  `timeout_chunk_btree_self_naming_leaf.h5` keeps the timeout's input.

- **#2125, the drawer and file list on VS Code 1.85.** The release run's
  Electron suite on VS Code 1.85.0 checks it: the map-first, narrow-toolbar
  and one-editor suites measure the drawer, the list and the Bounds fields
  there, and `css-floor.test.ts` fails a CSS function newer than Chromium 114
  with no fallback before it. The manual pass runs on current VS Code.

- **#2682, BUFR files and the walkthrough's map commands on VS Code 1.85.**
  The release run's Electron suite on VS Code 1.85.0 checks it: the BUFR
  page suites read reports and draw stations, and the onboarding suite runs
  Step Forward and Export from the walkthrough and probes the new month.
  `abort-signals.test.ts` covers the signal the BUFR page now builds, and
  `api-floor.test.ts` fails a call newer than Node 18.15 or Chromium 114.
  The manual pass runs on current VS Code.

- **#2134, the source view after an ICON field.** The Electron test
  `icon-source-view.test.ts` drives the real panel from the source view over an
  ICON field and back to an ordinary message, and checks what is drawn and the
  picker. The picker rules are unit-tested in `render-panel-shared.test.ts`.

- **#2206, a crafted grid file that claims millions of cells.** No real
  file is like it, and section 34's checks attach real grid files.
  `crates/fieldglass/tests/unstructured_attach_cost.rs` attaches a 29 kB
  NetCDF-4 grid file that declares 64 Mi cells under the extension's 64 MiB
  limit and holds the peak under 1 MiB, and places a regular grid whose
  centers deflate to under a bit a cell. The Electron test
  `icon-grid-files.test.ts` checks that a grid file over the limit is passed
  over beside a field, and placed when chosen or remembered.

- **#2209, ICON grids 39, 61 and 63 named.** No fixture is on those grids,
  and section 34's checks cover how a grid's name and DWD's folders read on
  the page. `unstructured_attach.rs`
  `each_icon_grid_dwd_publishes_is_named_by_its_number_and_cell_count` checks
  the name of each of DWD's six grids at its cell count, and none on the
  cell centers at another count, or from another center. `grid-files.test.ts`
  checks the folders the page names, grid 39's under `icon-eps`.

- **#2207, an ICON field's grid files read once on open.** Speed, which a
  manual pass can't judge. Section 34's checks cover what is drawn. The
  Electron test `icon-grid-files.test.ts` checks that each file beside the
  field is attached once, and that files the look tried and must not keep
  don't overrule the user's choice; `unstructured_attach_cost.rs` checks
  that the first listing after an attach builds nothing.

- **#2208, CLAT and CLON beside the same grid's NetCDF file.** No grid
  NetCDF file is in this plan's samples (ADR-0019 D10), and the synthetic one
  the tests use is the only grid file with CLAT and CLON to match.
  `crates/fieldglass/tests/icon_grid_netcdf.rs` attaches the grid file and
  the CLAT and CLON in either order, and holds the agreement to one packing
  step: just inside it is taken, just past it is refused. The Electron test
  `icon-grid-files.test.ts` opens the field with all three beside it, in
  either name order, and checks that it is placed and drawn with nothing to
  choose.

- **#2257 and #2282, CLAT and CLON for several members or point sets in one
  file.** DWD publishes its ICON-EPS coordinates per member and per point set,
  and no sample in this plan holds two members' or two point sets' in one
  file. The synthetic ones the tests use are made for it.
  `crates/fieldglass/tests/unstructured_attach.rs` opens and attaches two
  members' copies and checks the field is placed, refuses copies with other
  values, refuses a coarse copy one cell off on a fine grid, and checks that
  coordinates for a point set no field is on are named in `skipped` while the
  rest are attached. The Electron test `icon-grid-files.test.ts` opens a field
  with each such file beside it and checks that it is placed.

- **#2316, coordinates that reuse one bitmap.** Only a crafted file asks
  for a pass over millions of cells in a few bytes; DWD's and MeteoSwiss's
  coordinates carry no bitmap, so no sample can show it, and a manual check
  would be a timing. `crates/fieldglass/tests/unstructured_attach.rs` builds
  the issue's file in memory: 400 copies encoded as the first attach and,
  in the open file, place the field; copies a step off are refused on an
  attach and leave the field unresolved in the open file; and a hundred grids
  that reuse one bitmap are refused on an attach, while in the open file only
  the first two are placed.

- **#2324, Cancel while an ICON field is first placed.** Pressing Cancel
  while the CLAT and CLON are read passes or fails by timing, as #2143 does.
  `crates/fieldglass/tests/cancel.rs` cancels the first decode of the D2
  2 m temperature at a sample of every check it passes (and the last), and
  checks that each fails as `canceled` and the listing after it places the
  field. `crates/fieldglass/tests/unstructured_attach.rs` cancels at every
  check while two copies of a CLON are compared and during an attach, and
  checks that a canceled build gives back what it counted against the
  file's budget for coordinates that reuse a bitmap.

- **#2337, a canceled array-path call fails as canceled.** No host cancels
  these calls in a way a user sees: the editor drops a canceled call's
  answer and the browser module has no cancel. `crates/fieldglass/tests/cancel.rs`
  sets the flag at every check `axis_values`, `decode_line`,
  `vector_mismatch`, a sharded `plan_window` and two refused windows pass,
  and checks each fails as `canceled` until the flag is set past the last,
  where the answer is the uncanceled one. It also checks `variables()`
  never reads a set flag and lists the same notes.

- **#2143, a canceled message pick in the GRIB editor.** Pressing Cancel
  while a picked message is being drawn depends on the machine's speed, so a
  manual check would pass or fail by timing. `canceled-pick.test.ts` holds the
  pick's render in the real editor until Cancel is pressed, then changes the
  colormap, and checks the picture, the list, Copy View, the view in Export
  PNG and the tab title after each step. It covers one pick, two picks, a
  recolor during a pick, the source view over an ICON field, a message
  restored from a saved view, and a pick that fails.

- **#2142, a canceled spacing change and Contours "only" after a cancel.**
  Whether Cancel lands while lines are being drawn depends on the machine's
  speed, so a manual check would pass or fail by timing. In
  `canceled-overlays.test.ts` the real panel holds the overlay, arrow or
  contour request until Cancel is pressed, then checks the screen, the PNG
  Export PNG makes and the view Copy View copies: a canceled graticule
  spacing change, a canceled arrow spacing change, and "only" ticked again
  after a cancel took the isolines. `canceled-pick.test.ts` checks that Copy
  View and Save View refuse after a canceled recolor, projection change or
  slice step, after a failed render, after a range refused over a canceled
  recolor, and after a range refused with nothing failed before, and that
  all three go through once the range is fixed. It also presses Copy View
  and Save View while a recolor is being drawn: they wait, refuse when the
  recolor is canceled or never answered, and describe the finished picture
  when it lands, and on a field with no cells they refuse as Export PNG
  does (#2168). `canceled-overlays.test.ts` toggles "only" after a cancel
  that kept the isolines and checks that nothing is asked for (#2169).
- **#2167, the No data swatch on a reduced grid with no kept plan.** The
  count failed only when no kept warp plan served it: a warp over the plan
  budget, which in the extension means a bilinear warp past about 11
  megapixels. A reduced grid with masked cells drawn that large can't be told
  apart by eye from one drawn off a plan. `tests/warp_is_memoized.rs`
  `a_reduced_grid_counts_no_data_against_its_widened_raster` holds the count
  on the N32 reduced Gaussian fixture to a fresh projection, before a draw,
  over the budget and off a kept plan, and for a box target the caller sized.
  The addon test `a_reduced_grid_over_the_plan_budget_counts_its_no_data`
  renders the masked reduced 10° lat/lon fixture over the budget and checks
  its `maskedPixels` and RGBA against a draw off a kept plan. Section 33's
  swatch checks cover the ordinary path.
- **#2276, a numeric array argument the browser module can't allocate.**
  Nothing to see: the refusal is an `invalid_option` error in place of a
  WebAssembly trap, for a value no page passes by accident.
  `crates/fieldglass-wasm/tests/node/conformance.mjs` ("numeric array
  arguments") passes hostile lengths and non-arrays to `contours`,
  `contoursLonLat`, their twins, `open`, `validateGrib2`,
  `decodeDisplayPrefix` and `attachGrid`, then checks every accepted form
  still answers the same; `tests/node/fetchplan.mjs` does `verifyEnvelope`.
- **#2280, freeing a browser-module handle after a caller's getter threw.**
  Nothing to see: the case needs a getter written to throw.
  `crates/fieldglass-wasm/tests/node/conformance.mjs` ("a caller's exception
  while arguments are read") calls every method that reads a caller object,
  each `*Async` twin too, with a throwing proxy and a throwing getter, checks
  the exception is the caller's own, thrown, and then frees the handle and
  its fields; `zarr.mjs` and `fetchplan.mjs` do the Zarr and planner calls.

- **#2244, the BUFR and EPSG notices in the extension's and the npm package's
  NOTICE files.** The files are text, and
  `crates/fieldglass/tests/third_party_notices.rs` holds each to its credits
  and license texts and holds the list to the features each host builds.
- **#2295, Compare With… and Copy Image to Clipboard keep the focus.** The
  defect is a race between a command and the focus VS Code gives the map,
  which by hand almost always lands in the order that already worked. In
  `extension/src/test/suite/commands.test.ts`, "Compare With… keeps the
  focus on Compare when the page gets the focus after it moved it" makes the
  late focus happen on purpose, through VS Code, and checks that a press on
  the map or a control put away ends it; "Copy Image to Clipboard puts the
  PNG on the clipboard and leaves the focus on the control that had it"
  covers the copy.
- **#2343, Copy Image to Clipboard tries once more when the focus comes
  back.** VS Code taking the map's focus away for a moment as it shows it is
  rare by hand and can't be made to happen on purpose. In
  `extension/src/test/suite/commands.test.ts`, the "Copy Image …" tests run
  the command against a stand-in clipboard and focus in the page: a write
  refused as the focus goes and tried again once it is back, tried only
  once more, not tried again after the wait ran out or for another error.
  Section 35's Copy Image check covers the copy itself.

- **#2290, an HDF5 file with a named datatype or shared messages opens.** No
  sample in this plan has a committed datatype or a shared message heap,
  and a fixed file only shows that it opens. The tests in
  `crates/fieldglass-netcdf/tests/hdf5_shared_messages.rs` read the three
  fixtures built by `tools/build_hdf5_shared_message_fixtures.py` against
  h5py's values: a dataset and attributes of a committed datatype in the
  earliest and latest file formats, and dataspaces, datatypes, fill values,
  filter pipelines and attributes kept in the shared message heap. They
  also patch the records to check that one of a version not read leaves
  the dataset out, that a damaged one fails it, and that an attribute's
  note names why it was left out. The fixtures are in the napi
  characterization golden.
- **#2376, a refusal and its finding say the same words, and a TIFF
  refused at its first IFD cites its rule.** Neither host shows a finding
  built from a refusal yet, and the extension has no findings panel, so
  there is nothing to see. `every_refusal_is_the_validators_fatal_finding`
  (`crates/fieldglass/tests/refusal_is_its_finding.rs`) compares each
  refusal's `Finding::refused` message with the validator's finding on
  every committed GRIB2 fixture.
  `a_fault_in_the_first_ifd_cites_the_rule_it_ends_a_later_chain_under`
  and `a_first_ifd_offset_of_zero_cites_the_chain_rule_and_a_bad_header_none`
  (`crates/fieldglass-geotiff/tests/malformed.rs`) and
  `a_tiff_refused_at_its_first_ifd_is_a_fatal_chain_finding`
  (`crates/fieldglass/tests/findings.rs`) cover the TIFF rule.
- **#2408, a finding's message is the reader's words alone, and `found`
  and `expected` hold bare values.** The extension shows no findings yet,
  and the one change it does show, a GRIB2 refusal's error no longer
  saying "message at offset N", is a rewording its own test still matches
  (`open-problems.test.ts`). `a_refused_findings_message_is_the_readers_words_alone`
  and `found_expected_and_used_are_bare` (`crates/fieldglass/tests/findings.rs`),
  `a_refused_chunks_finding_says_the_readers_words_and_where_in_the_chunk`
  (`crates/fieldglass/tests/kerchunk_grib.rs`) and
  `every_refusal_is_the_validators_fatal_finding` cover the messages, and
  the conformance suite records the validator's.
- **#2366, count-built error and finding messages agree in number ("1 byte").**
  Wording only, on damaged input at exact sizes. Exact-text tests cover it
  (`fieldglass-core/tests/message_numbers.rs` and the tests beside each message).

- **#2391, a TIFF directory with a bad tag cites its own rule.** As with
  #2376, neither host shows the rule of a refusal or has a findings panel,
  so there is nothing to see.
  `a_fault_in_a_field_cites_the_rule_it_breaks_at_any_ifd`,
  `an_entry_count_over_the_cap_cites_the_reader_limit_at_its_ifd` and
  `the_problem_that_ended_the_chain_is_kept_past_the_cap_of_its_rule`
  (`crates/fieldglass-geotiff/tests/malformed.rs`) cover it.

- **#2407, a bad TIFF directory offset is placed where it is written.** No
  host shows a finding's location yet; only the refusal's words change, and
  the tests read them. `a_first_ifd_offset_past_the_end_is_at_the_header_field`,
  `a_next_ifd_offset_past_the_end_is_at_its_field` and the tests beside them
  (`crates/fieldglass-geotiff/tests/malformed.rs`) assert each location and
  message. `an_ignored_tag_cites_the_rule_of_its_fault` and
  `a_dropped_repair_is_counted_on_a_repair_not_on_the_chain_end` there cover
  the rule of an ignored tag and the count of a capped list.

- **#2443, a classic NetCDF variable past the end of the file is placed at
  its header field.** Open `numrecs_huge_cdf1.nc` from
  `crates/fieldglass-netcdf/tests/fixtures/` in the extension and draw `v`.
  The error reads "numrecs says 60000000 records, and the 248-byte file
  holds 2 of this variable's records" and ends `(at variable "v", byte 4)`.
  `crates/fieldglass/tests/classic_data_past_the_end.rs`, through `Session`,
  and `crates/fieldglass-netcdf/tests/classic_data_past_the_end.rs`, through
  the whole decode and the fetch plans, assert each location and message.

- **#2458, a NetCDF-4 variable past the end of the file is worded as a
  classic one is.** No manual check: no committed file has data past its
  end, and only the refusal's words change.
  `crates/fieldglass/tests/hdf5_data_past_the_end.rs` cuts or patches h5py
  files and asserts each message through `Session`, the whole and region
  decodes and the fetch plans.

- **#2447, a classic NetCDF variable whose `begin` lies inside the header is
  refused at that field.** No committed file has such a `begin`, and the
  files that show it are built in the tests.
  `crates/fieldglass/tests/classic_begin_in_header.rs`, through `Session`,
  and `crates/fieldglass-netcdf/tests/classic_begin_in_header.rs`, through
  the whole decode and the fetch plans, assert the location and message for
  a fixed and a record variable at `begin` 0, and that the other record
  variables read and are not blamed.

- **#2453, a classic NetCDF variable whose data would overlap the other kind
  of variable's is refused at its `begin` field.** No committed file has such
  a `begin`, and the files that show it are built in the tests.
  `crates/fieldglass/tests/classic_begin_in_fixed_data.rs`, through
  `Session`, over CDF-1 and CDF-2, and
  `crates/fieldglass-netcdf/tests/classic_begin_in_fixed_data.rs`, through
  the whole decode and the fetch plans, assert the location and message for
  a record variable inside the fixed data or its padding, a fixed variable
  among the records, and a record variable past its record, and that the
  other variables read and are not blamed, including when two wrong record
  `begin`s outnumber the fixed variable they overlap.

- **#2377, a classic NetCDF open makes no more allocations than before
  #2286.** Nothing to see by eye. The perf gate counts the allocations of
  `netcdf-classic-{D,S,L}/open` against `docs/performance.md`, and
  `crates/fieldglass/tests/classic_header_names_the_variable.rs` still pins
  where the header errors point.

- **#2449, the Zarr findings list's counts.** Nothing to see by eye: no
  current output changes. The `truncated_findings_` tests and
  `a_mark_past_the_cap_keeps_the_count` in
  `crates/fieldglass-zarr/src/rules.rs` cover it.
- **#2473, a Zarr key nested past 128 segments.** No sample or writer has
  one, and the store it takes is thousands of folders deep, which is no
  check to make by hand. `crates/fieldglass-zarr/tests/deep_paths.rs` opens
  10,000-deep consolidated keys of both editions and a 3,000-deep walked
  store, each of which aborted the test binary before, and holds the limit
  at 128 on every route; `a_ten_thousand_deep_key_opens_and_both_readers_agree`
  and `both_readers_ignore_a_group_past_the_depth_limit`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`) do the
  same for a reference document.
- **#2495, listing a file of many variables.** No sample has thousands of
  variables, and the change is to how long a listing takes, not what it
  says. `crates/fieldglass/tests/listing_scales_linearly.rs` lists classic
  files of 400 to 8,000 fields and fails when twice the fields allocate
  more than 2.5 times as often or four times the fields take more than nine
  times as long. The `an_indexed_lookup_agrees_with_the_descent` tests in
  `fieldglass-netcdf` and `fieldglass-zarr`, and the `array_index_tests` in
  `crates/fieldglass-core/src/array.rs`, check that the index finds what the
  old search did.
- **#2504, listing variables on axes that cannot be degrees.** As for #2495:
  the change is to how long a listing takes, not what it says.
  `listing_scales_linearly.rs` gains files whose fields sit on a latitude of
  200, and files whose fields each have their own axes, and fails on them
  before this change. `crates/fieldglass-core/tests/placer.rs` checks that a
  `Placer` answers what each placement alone does and reads each axis once,
  and `a_kept_slot_is_the_slot_a_count_finds` in
  `crates/fieldglass-netcdf/src/hdf5/group.rs` checks the kept dataset slots.
- **#2479, a walked Zarr store that nests groups deep.** No writer makes
  one, and a chain of thousands of folders is no check to make by hand.
  `a_walk_stops_at_the_first_group_past_the_limit`
  (`crates/fieldglass-zarr/tests/deep_paths.rs`) opens 5,000-deep stores of
  both editions and counts the 129 folders listed,
  `crates/fieldglass-zarr/tests/walk_cost.rs` and
  `crates/fieldglass-fetchplan/tests/kerchunk_walk_cost.rs` count what the
  walk and the tree allocate, and
  `both_readers_stop_a_walk_at_the_first_group_past_the_depth_limit`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`) holds
  `KerchunkRefs::findings` to the walk's.
- **#2517, `KerchunkRefs::findings` on a deep reference set.** Only a
  crafted reference set tens of thousands of folders deep shows it, and
  no writer makes one. `crates/fieldglass-zarr/tests/below_leaves_cost.rs`
  times the lookup at two depths,
  `crates/fieldglass-zarr/tests/below_leaves.rs` compares what it finds
  with the old search of every ancestor on generated directories, and
  `crates/fieldglass-fetchplan/tests/readers_agree.rs` holds both readers'
  findings equal.
- **#2476, where a Zarr or HDF5 repair finding is placed.** The extension
  shows no findings, so there is nothing to see in it. The findings' JSON
  holds the change: `a_finding_about_an_arrays_document_is_at_the_array`
  (`crates/fieldglass-zarr/src/store.rs`) and
  `both_readers_place_a_finding_at_its_array`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`) pin the
  Zarr variable, `an_attribute_float_read_past_its_offset_is_read_and_named`
  (`crates/fieldglass/tests/damaged_dataset_header.rs`) the HDF5 object, and
  the conformance suite's `zarr/repairs_v2/findings` and
  `zarr/repairs_v3/findings` cases hold every
  host to it.
- **#2469 and #2499, Zarr consolidated metadata read by a walk's rules.**
  No writer makes a `.zmetadata` with an unreadable array or a node below
  an array, so there is no sample to open. The picker's
  `.zmetadata entry not read` and the reason's `(.zmetadata)` are pinned in
  `extension/src/test/unit/reasons.test.ts`. The store is pinned by
  `an_unreadable_document_is_the_one_its_bytes_came_from` and
  `consolidated_metadata_lists_no_node_below_an_array`
  (`crates/fieldglass-zarr/src/store.rs`), and the two readers' agreement by
  `both_readers_ignore_what_v3_consolidated_metadata_lists_below_an_array`
  and `both_readers_place_a_finding_at_its_array`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`).
- **#2511, a finding or reason about a v3 consolidated entry names the root's
  `zarr.json`.** No writer makes a damaged entry. The picker's
  `consolidated entry not read` and the row's sentence are pinned in
  `extension/src/test/unit/reasons.test.ts`. The store is pinned by
  `a_finding_about_a_v3_consolidated_entry_names_the_root_document` and
  `an_unreadable_document_is_the_one_its_bytes_came_from`
  (`crates/fieldglass-zarr/src/store.rs`) and, over the hand-built
  `left_out_consolidated_v3.zarr.zip`, by
  `a_store_of_only_consolidated_metadata_names_the_root_document`
  (`crates/fieldglass-zarr/tests/zipped_stores.rs`) and the conformance
  suite's `zarr/left_out_consolidated_v3/left_out` and `.../findings`
  cases. The two readers' agreement is pinned by
  `both_readers_place_a_finding_at_its_array`.
- **#2577, a finding about a v2 `.zmetadata` entry names the `.zmetadata`.**
  No manual check: the change is a finding's `object` and words, which the
  extension does not match on. The store is pinned by
  `a_finding_about_a_zmetadata_entry_names_the_zmetadata`
  (`crates/fieldglass-zarr/src/store.rs`), over a store of only the
  `.zmetadata`, one that holds the documents under their own keys too, and a
  walked one; the two readers' agreement by
  `both_readers_name_the_zmetadata_for_its_entries`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`); and every
  host by the conformance suite's `zarr/repairs_v2/findings` case.
- **#2619 and #2620, a Zarr fill value that is no value of its type, and a
  decimal `float32` sentinel.** No manual check: no sample has either. The
  values and findings are pinned by
  `crates/fieldglass-zarr/tests/fill_value_of_type.rs` over v2, v3 and
  consolidated stores, placement by
  `a_decimal_sentinel_on_a_float32_coordinate_is_masked_in_placement`, and
  what a host reads by
  `zarr_float32_sentinels_and_fill_values_through_a_session`
  (`crates/fieldglass/tests/out_of_type_attributes.rs`).
- **#2700, a `double` fill or missing value on a NetCDF `float` read as the
  nearest `float`.** No manual check: no sample has one, as netCDF-C will
  not write such a `_FillValue`, and the editor does not show findings.
  `crates/fieldglass/tests/narrowed_sentinel.rs` reads the values and
  findings of `netcdf_narrowed_sentinel_classic.nc` and
  `netcdf4_narrowed_sentinel.nc` through a `Session`, and checks a kerchunk
  reference to each reads the same cells as missing.
- **#2717, a `float` sentinel just past the range that rounds to the
  largest `float`.** No manual check: no sample has one, and the editor
  does not show findings. `crates/fieldglass/tests/narrowed_sentinel.rs`
  reads -3.40282346638529e38 as `-FLT_MAX` in both NetCDF fixtures,
  patched, and `crates/fieldglass/tests/out_of_type_attributes.rs` in a
  classic file and a Zarr v2 store, each through a `Session`.
- **#2718, an `_Unsigned` fill or missing value stated past the signed
  range in a Zarr store or a kerchunk reference.** No manual check: no
  sample has one, and the editor does not show findings.
  `crates/fieldglass-zarr/tests/unsigned_sentinel.rs` reads the values,
  findings and placement of v2 and v3 stores, and
  `crates/fieldglass/tests/kerchunk_unsigned_sentinel.rs` checks that
  kerchunk's reference to `netcdf4_unsigned.nc`, and one to the classic
  file, read `mvu` as the file does.
- **#2692, a Zarr v2 `fill_value` and `_FillValue` attribute that differ.**
  No manual check: no sample has one, the values read are unchanged, and
  the editor does not show findings.
  `crates/fieldglass-zarr/tests/fill_value_attribute.rs` pins the cells
  masked and the `zarr.attributes.fill-value` findings of
  `fill_value_attribute_v2.zarr.zip`.
- **#2777, a kerchunk reference to a plain HDF5 file whose fill is 0.** No
  manual check: the values read are unchanged, and the editor does not
  show findings. `crates/fieldglass/tests/kerchunk_hdf5_default_fill.rs`
  reads kerchunk's references to `plain_hdf5_fill.h5` and
  `classic_missing_zero.nc` against the files, through a store and a
  `Session`, and pins the
  `zarr.reference.fill-value` findings.
- **#2804, a compressed Zarr chunk past 256 MiB is refused, and a GRIB2
  PNG image of wider pixels than its values.** No manual check: no sample
  store or file has either, and the refusal is the one an HDF5 chunk past
  the ceiling already gives in the editor (the
  `hdf5_chunk_past_ceiling.h5` check above). `crates/fieldglass/tests/kerchunk_chunk_ceiling.rs`
  reads kerchunk's reference to that file through a store and a `Session`,
  checks each refusal equals the file's and that the read holds under
  4 MiB; `crates/fieldglass-zarr/tests/chunk_ceiling.rs` covers each
  compressor, shards and `fixedscaleoffset` codes; and
  `crates/fieldglass-grib2/tests/allocations_ahead_of_data.rs` the PNG
  buffer.
- **#2837, a later release reading a region of a chunk with no codec by
  range.** No manual check: the CHANGELOG cites it as the change that would
  lift a refusal this release makes, and nothing of it is built here.
  `crates/fieldglass/tests/kerchunk_contiguous_past_ceiling.rs` pins today's
  behavior: an HDF5 contiguous dataset and a NetCDF-3 variable past 256 MiB
  read from the file and are refused through a kerchunk reference.
- **#2829, a chunk no filter compresses is refused past 256 MiB through a
  kerchunk reference, as out of its file.** No manual check: the refusal
  comes before anything is read, and
  `crates/fieldglass/tests/kerchunk_no_decompressor_ceiling.rs` reads
  `chunk_no_decompressor.h5` and kerchunk's reference to it, a shuffle-only
  `float64` chunk of 256.2 MiB, a shuffle-only `int16` one of 600 MiB, a
  gzip twin and an unfiltered one, and pins the same refusal both ways.
  `crates/fieldglass-zarr/tests/chunk_ceiling.rs` pins it for a chunk with
  no codec, with `shuffle` or `crc32c` alone, and before a host is asked to
  fetch one.
- **#2813, a Zarr or HDF5 chunk of more than 64 Mi values reads a region
  of it.** No manual check: no sample store or file has such a chunk, and
  the chunks that are tested are built in the tests, a few kilobytes that
  decode to 80 or 160 MiB. `crates/fieldglass-zarr/tests/chunk_past_field_cap.rs`
  reads planes of a `uint8` and an `int16` chunk and of a shard given whole
  and by range, with each read's peak held under a bound, and pins the
  refusal of a region past the field cap and of a small read of a chunk past
  both limits; `crates/fieldglass-netcdf/tests/hdf5_chunk_past_field_cap.rs`
  reads `hdf5_chunk_past_field_cap.h5` against libhdf5's values;
  `crates/fieldglass/tests/zarr_chunk_past_field_cap.rs` draws time steps
  through a `Session`; `grib_codec.rs` and the GeoTIFF `decode.rs` pin the
  refusal of a chunk decoded whole past the field cap.
- **#2785, which kerchunk references get the `zarr.reference.fill-value`
  finding.** No manual check: the values read are unchanged, and the editor
  does not show findings. `crates/fieldglass/tests/kerchunk_hdf5_default_fill.rs`
  pins the finding on `plain_hdf5_unwritten_chunk.h5`, whose first chunk is
  unwritten and whose other array is inline, and none on
  `mzz_single_zarr_inline.kerchunk.json`;
  `crates/fieldglass/tests/kerchunk_netcdf_dimensions.rs` pins it on a
  coordinate too, and `crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`
  each chunk form and none on `clash_v2.kerchunk.json`.
- **#2803, a kerchunk reference that holds no chunk of an array.** No
  manual check: the values read are unchanged, and the editor does not
  show findings. `crates/fieldglass/tests/kerchunk_hdf5_default_fill.rs`
  pins the finding on the never-written `e` of
  `plain_hdf5_unwritten_chunk.h5`, through a store and a `Session`, and
  none on a reference with no byte range, an array of no cells, or a Zarr
  store that is no reference.
- **#2783, CF attributes stated as several strings, and a text scale
  factor or offset.** No manual check: no sample has any, and the editor
  does not show findings. The one value change, a pair with one of its two
  no number now unpacked by neither, is pinned on `po`, `ps`, `pl` and
  `pt`.
  `crates/fieldglass-netcdf/tests/string_array_cf_attributes.rs` pins the
  cells and findings of `string_array_cf_attributes.nc`;
  `crates/fieldglass/tests/kerchunk_netcdf_string_array_attributes.rs`
  reads kerchunk's own reference to it, through a store and a `Session`;
  `crates/fieldglass-zarr/tests/opaque_cf_attributes.rs` pins the other
  JSON forms.
- **#2800, Zarr metadata that writes a bare `NaN`, `Infinity` or
  `-Infinity`.** No manual check: no sample writes one, and the editor does
  not show findings. `crates/fieldglass/tests/kerchunk_non_finite_attributes.rs`
  reads kerchunk's own reference to `non_finite_missing.nc` against the
  file, through a store and a `Session`, and pins the masked cells, the
  attributes and the `zarr.metadata.json` findings of both readers;
  `crates/fieldglass-zarr/tests/non_finite_json.rs` reads the four
  `stores/non_finite_*` stores zarr-python wrote, and
  `crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs` each
  inline document a reference can hold one in.
- **#2719, a CF fill value or valid range stated as text, and kerchunk's
  dropped `_FillValue`.** No manual check: no sample has either, and the
  editor does not show findings. `crates/fieldglass/tests/kerchunk_netcdf_text_attribute.rs`
  reads kerchunk's own references to `cf_packed_data.nc` and
  `missing_value_classic.nc` against the files, through a store and a
  `Session`; `crates/fieldglass-zarr/tests/text_cf_attributes.rs` and
  `crates/fieldglass-netcdf/tests/text_cf_attributes.rs` pin the values and
  findings of text that holds numbers and text that does not.
- **#2772, a 64-bit integer fill or missing value beside a value one
  `f64` away.** No manual check: no sample has one, and the editor does
  not show findings. `crates/fieldglass-zarr/tests/wide_sentinels.rs` pins
  the cells and findings of the v2 and v3 stores
  `wide_sentinel_v2.zarr.zip` and `wide_sentinel_v3.zarr.zip`,
  `crates/fieldglass/tests/kerchunk_wide_sentinel.rs` reads kerchunk's
  reference to `wide_sentinel.nc` against the file, an axis and a
  placement, and `crates/fieldglass-geotiff/tests/wide_nodata.rs` an
  `Int64` and a `UInt64` band.
- **#2663, a Zarr `float32` fill value that rounds to zero, and a string
  fill value in a finding.** No manual check: no sample has either, and the
  change is a finding the extension does not match on. The values and
  findings are pinned by
  `a_float32_fill_value_that_rounds_to_zero_is_read_as_zero_and_said` and
  `a_fill_value_finding_writes_a_string_in_its_quotes`
  (`crates/fieldglass-zarr/tests/fill_value_of_type.rs`), the two readers'
  agreement by `both_readers_find_a_fill_value_of_no_value_of_its_type`, and
  what a host reads by
  `a_zarr_fill_value_that_rounds_to_zero_is_said_through_a_session`
  (`crates/fieldglass/tests/out_of_type_attributes.rs`).
- **#2693 and #2701, a Zarr fill value the JSON parser alters.** No manual
  check: no sample has a fill of 1e-400, or an integer fill written as
  `100.0` or `1e2`, and the change is a finding the extension does not
  match on. The values and findings are pinned by
  `a_fill_value_too_small_for_a_double_is_read_as_zero_and_said_on_v2`,
  `an_integer_fill_value_the_parser_cannot_hold_is_compared_as_written` and
  `a_v3_integer_fill_value_written_with_a_fraction_or_exponent_is_said`
  (`crates/fieldglass-zarr/tests/fill_value_of_type.rs`), the two readers'
  agreement by `both_readers_find_a_fill_value_of_no_value_of_its_type`, and
  what a host reads by
  `a_zarr_fill_value_too_small_for_a_double_is_said_through_a_session`
  (`crates/fieldglass/tests/out_of_type_attributes.rs`).
- **#2699, a Zarr v2 `bool` array's fill value hides no stored value.** No
  manual check: a Session draws no `bool` array, and no sample has a
  `bool` coordinate. The values are pinned by
  `a_v2_bool_fill_value_hides_no_stored_value` and
  `a_bool_fill_value_is_read_as_zero_or_one`
  (`crates/fieldglass-zarr/tests/fill_value_of_type.rs`), and what a host
  reads by
  `a_zarr_v2_bool_fill_value_hides_no_stored_value_through_a_session`
  (`crates/fieldglass/tests/out_of_type_attributes.rs`).

- **#2579, a refusal of a Zarr v3 consolidated entry calls it the entry.** No
  manual check: the change is the words of a reason, and no sample is such a
  store. `a_refusal_of_a_consolidated_entry_names_the_entry`
  (`crates/fieldglass-zarr/src/store.rs`) and
  `both_readers_refuse_a_consolidated_entry_as_the_entry`
  (`crates/fieldglass-fetchplan/tests/kerchunk_object_source.rs`) pin them.

- **#2518, an HDF5 B-tree node, fractal heap block or chunk-index block
  that fails its checksum is damage.** No sample has a damaged block; the
  three fixtures `tools/build_hdf5_damaged_block_checksum_fixtures.py`
  writes each change one field of one block per object and leave its
  checksum stale. What the editor shows is the left-out reason `Session`
  returns, or the read's error. `crates/fieldglass/tests/hdf5_block_checksums.rs`
  opens each: objects whose attribute B-tree has a damaged leaf or internal
  node, or whose heap has a damaged direct or indirect block, are left out
  as damaged and the control beside them is listed with its attributes
  (`a_btree_v2_node_that_fails_its_checksum_leaves_its_object_out`,
  `a_fractal_heap_block_that_fails_its_checksum_leaves_its_object_out`),
  and a read of a dataset whose Fixed or Extensible Array header, data,
  index or secondary block is damaged is refused as `decode`
  (`a_chunk_index_block_that_fails_its_checksum_refuses_the_read`). The
  listing's filter probe leaves a damaged block to the read
  (`an_index_block_that_fails_its_checksum_is_left_to_the_read`,
  `crates/fieldglass-netcdf/tests/hdf5_unsupported_filter.rs`).

- **#2531, a paged Fixed or Extensible Array chunk index reads.** Open
  `crates/fieldglass-netcdf/tests/fixtures/hdf5_paged_fixed_array.h5` and
  draw `v`: rows 0 to 14 (to column 43) show a ramp from 0, the rows after
  show the fill value -1 up to row 29 column 17, and the rest of row 29
  shows 2048 to 2099. Before #2531 the draw failed with "is paged, which is
  not decoded yet". `hdf5_paged_chunk_arrays.rs`
  (`crates/fieldglass-netcdf/tests/`) reads all four datasets of the two
  fixtures `tools/build_hdf5_paged_chunk_array_fixtures.py` writes as h5py
  reads them (`a_paged_fixed_array_reads_as_h5py_reads_it`,
  `a_paged_extensible_array_reads_as_h5py_reads_it`), reads no page never
  written (`a_page_never_written_is_not_read`), and refuses a read when a
  page it reads, or the block that holds the page bitmap, fails its
  checksum (`every_page_read_is_checked_against_its_checksum`).

- **#2545, a B-tree v2 record count is the leaf's width at every level.**
  No manual check: no sample has a B-tree whose leaf holds 256 or more
  records, which libhdf5's node sizes never write, so nothing the editor
  shows changes. `hdf5_btree_v2_wide_count.h5`, an h5py file whose link
  index `tools/build_hdf5_btree_v2_wide_count_fixture.py` rewrites in
  4096-byte nodes, lists its 49 datasets with their values
  (`a_depth_two_tree_of_wide_leaves_lists_every_link`,
  `crates/fieldglass-netcdf/tests/hdf5_btree_v2_record_widths.rs`), and
  `record_count_width_is_the_leaf_width_at_every_level`
  (`crates/fieldglass-netcdf/src/hdf5/heap.rs`) pins each level's widths.

- **#2584, the bytes one HDF5 fractal heap holds are capped at 256 MiB.**
  No sample comes near it: the largest heap in the committed files holds
  560 KiB, so nothing the editor shows changes. A heap past the cap is
  built in memory, deflated or checksummed blocks of 16 MiB of zeros, by
  `a_filtered_heap_past_the_bytes_it_may_hold_is_refused` and
  `a_checksummed_heap_past_the_bytes_it_may_hold_is_refused`
  (`crates/fieldglass-netcdf/src/hdf5/heap.rs`), which check that it is
  refused as past the limit, that the block crossing it is never read,
  and that 16 blocks, exactly the limit, are read. A crossing block that is
  also damaged is damage (`a_damaged_block_that_crosses_the_held_limit_is_damage`),
  and the shared-message heaps of one traversal share one limit, with a
  heap two indexes name parsed once
  (`the_shared_heaps_of_a_traversal_hold_one_limit_between_them`,
  `crates/fieldglass-netcdf/src/hdf5/shared.rs`).

- **#2546, a fractal heap direct block is checked when an object is first
  read from it.** No sample has a damaged heap block. The editor shows the
  attribute-not-read reason the listing returns.
  `hdf5_damaged_shared_heap_block.h5`, which
  `tools/build_hdf5_damaged_block_checksum_fixtures.py` writes with one
  value changed in one of the shared message heap's four blocks, lists all
  twelve datasets, reports the four notes in that block as not read and
  reads the other eight, as h5py does
  (`a_damaged_shared_heap_block_refuses_only_the_messages_in_it`,
  `crates/fieldglass/tests/hdf5_block_checksums.rs`). In
  `crates/fieldglass-netcdf/src/hdf5/heap.rs`,
  `a_damaged_block_refuses_only_the_objects_in_it` checks the same for a
  checksummed and an unchecksummed heap, and that the refusal is kept;
  `a_failed_read_of_a_block_is_tried_again` that a failed read is not; and
  `a_heap_holds_only_the_blocks_read_from` that only those blocks are held.
- **#2611, GRIB2 template 5.1 read at WMO's octets.** No sample in this plan
  is a matrix-of-values message, and no producer but eccodes is known to
  write one; the two fixtures draw the same picture either way, and the
  editor does not show the repair finding. `decode_matrix.rs` in
  `crates/fieldglass-grib2/tests` checks the WMO-layout fixture's octets and
  fields and that the eccodes-layout one decodes to the same values with one
  `repaired` finding; `decode_matrix_reshape.rs` checks the true-matrix form
  against the GRIB1 decoder, and that a padded WMO section is not taken for
  eccodes' layout and the wheel's section short of its coefficients is
  refused; the `drs.rs` unit tests check every field's octet and how a
  layout is chosen from the section's counts.

## Recording the outcome

Note pass/fail per section in the release PR or issue, and keep the record in
`.release-check/PROGRESS.md` so the next cycle can see what was actually
exercised. **Date that file and name the version it covers** — a stale progress
file reads as current and is the one trap this plan has actually sprung.

**What this plan cannot see, by construction:** the value-level cross-checks
against eccodes all run in CI. This plan is only for the things that need eyes —
whether a picture is in the right place and reads correctly.
