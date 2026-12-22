// Tilted desk-stand enclosure for the gateway ESP32-S3 Feather + Adafruit 3.5" 480x320 TFT
// FeatherWing V2 (PID 3651). Print in PLA, no supports.
//
// Board coordinates come directly from Adafruit's Eagle file
// (`Adafruit 3.5in 480x320 FeatherWing Rev B.brd`), plus 21.3 mm measured total stack thickness
// (front of TFT glass to back of plugged-in Feather).
//
// Drop-in sandwich design (zero tall freestanding posts, only 4 screws total!):
//   - gw_tft_body  : tilted 20-deg desk cradle, prints back down. Four chunky corner columns are
//                    fused directly into the side walls and back plate; drop the Feather + TFT
//                    Wing straight in screen-face-up onto those 4 corner ledges (USB-C exits left,
//                    RESET notch on right).
//   - gw_tft_bezel : thin flat bezel frame (~6.7 mm tall), prints face down. Drops on top of the
//                    screen (0.7 mm air gap over the resistive touch glass so it never pinches it).
//
// Assembly: drop hardware in face-up, place bezel on top, drive 4 x M2.5 x 12-16 mm screws from
// the 4 front bezel corners straight through the FeatherWing's 3.0 mm mounting ears into the
// solid wall-fused corner columns of gw_tft_body.
//
// Local frame (before desk tilt):
//   x : along 480 px landscape width (Eagle Y shifted so board centre is x = 0; +x = USB-C = LEFT
//       when facing the screen in gw_tft_on_desk)
//   y : along 320 px landscape height (-Eagle X, right-handed; +y = TOP)
//   z : depth from front face of bezel (z = 0) toward the back (+z)

// ---- FeatherWing V2 geometry (Adafruit Rev B .brd) ----
wing_cy = 5.080;
wing_L = 85.344;                   // landscape width (main body + ears)
wing_body_W = 55.880;              // main PCB height under the 3.5" TFT
wing_ear_W = 66.040;               // outer height across the 4 M3 mounting ears
wing_ear_r = 2.54;
wing_pcb = 1.6;

// Right-handed transform from Eagle (ex, ey) to landscape (x, y) with +z toward the back:
//   x_hat = +ey  (USB-C at +x -> LEFT side when facing the screen!)
//   y_hat = -ex  (RESET at upper-right when facing the screen!)
function wpt(ex, ey) = [ey - wing_cy, -ex];

// 4 corner M3 mounting holes (3.0 mm drill)
wing_holes = [
  wpt(-30.480, -35.052),
  wpt( 30.480, -35.052),
  wpt(-30.480,  45.212),
  wpt( 30.480,  45.212),
];

// 3.5" TFT module on front of FeatherWing (Eagle X2 at (0, -4.826))
// Outer metal/glass bezel: 84.90 x 54.60 mm
tft_x0 = -37.40 - wing_cy;
tft_x1 =  47.50 - wing_cy;
tft_W  = tft_x1 - tft_x0;
tft_H  = 54.60;
tft_cx = (tft_x0 + tft_x1) / 2;

// Active 480x320 LCD viewing area: 72.82 x 48.96 mm (wider 9.2 mm chin on -x, 3.3 mm on +x)
act_x0 = -28.38 - wing_cy;
act_x1 =  44.44 - wing_cy;
act_W  = act_x1 - act_x0;
act_H  = 48.96;
act_cx = (act_x0 + act_x1) / 2;

// Stack Z dimensions (measured total stack = 21.3 mm, glass front to back of Feather)
tft_stack_total = 21.3;
tft_glass_h = 4.0;                 // TFT module + foam tape above Wing front PCB face
tft_bezel_gap = 0.7;               // air gap in front of resistive touch glass (zero phantom touch)
tft_front_t = 2.2;                 // front bezel face thickness (encloses flush counterbore)
tft_wall = 2.2;                    // beefy outer walls
tft_back_t = 2.2;                  // rear wall thickness
tft_back_clear = 2.0;              // air behind tallest Feather component (JST-PH)

// Z planes (z = 0 is the front face of the bezel)
tft_glass_z  = tft_front_t + tft_bezel_gap;             // 2.7 mm (front face of TFT glass)
wing_pcb_z0  = tft_glass_z + tft_glass_h;               // 6.7 mm (front face of FeatherWing PCB)
wing_pcb_z1  = wing_pcb_z0 + wing_pcb;                  // 8.3 mm (back face of FeatherWing PCB)
stack_back_z = tft_glass_z + tft_stack_total;           // 24.0 mm (back of plugged-in Feather)
case_in_z    = stack_back_z + tft_back_clear;           // 25.7 mm (inside of back wall)
case_D       = case_in_z + tft_back_t;                  // 27.9 mm total depth

// Seam plane between the thin front bezel and the deep desk-stand body
bezel_seam_z = 4.2;

// Feather plugged into back socket (USB-C flush at +x Wing edge)
f_back_pcb_z = stack_back_z - 6.0 - pcb;
usb_center_z = f_back_pcb_z + pcb + 1.6;

// Outer case size — super compact since the 4 Wing corner holes ARE the case screws!
in_W = wing_L + 2 * 1.4;           // 88.14 mm inside width
in_H = wing_ear_W + 2 * 1.0;       // 68.04 mm inside height
case_W = in_W + 2 * tft_wall;      // ~92.5 mm
case_H = in_H + 2 * tft_wall;      // ~72.4 mm
case_r = 4.5;

// Desk tilt (screen tilted UP 20 deg toward viewer)
stand_tilt = 20;
stand_foot_w = 14;

// Desk plane in local coordinates: anchored at back-bottom (z = case_D, y = -case_H/2)
function desk_y(z) = -case_H / 2 - (case_D - z) * tan(stand_tilt);

// Through-screw parameters (M2.5 x 12..16 mm from front bezel through Wing ears into body)
tft_screw_clear = 2.9;             // clearance bore through bezel
tft_screw_head  = [5.4, 1.8];      // counterbore for M2.5 pan / socket head (flush in front)
tft_screw_pilot = m25_pilot;       // 2.2 mm self-tapping pilot in body corner columns

echo(str("tft desk stand ", round(case_W * 10) / 10, " x ", round(case_H * 10) / 10, " x ", round(case_D * 10) / 10, " mm (tilt ", stand_tilt, " deg)"));

module tft_outline(w, h, r) offset(r = r, $fn = 36) square([w - 2 * r, h - 2 * r], center = true);

// ---- Hardware model (from Eagle .brd, for visual assembly & CGAL collision check) ----
module wing_pcb_2d() {
  difference() {
    union() {
      square([wing_L, wing_body_W], center = true);
      for (p = wing_holes) translate(p) circle(r = wing_ear_r, $fn = 24);
      for (sx = [-1, 1], sy = [-1, 1]) {
        ex = sx < 0 ? -wing_L / 2 + wing_ear_r : wing_L / 2 - wing_ear_r;
        translate([ex, sy * (wing_body_W / 2 + 2.54)]) square([wing_ear_r * 2, 5.08], center = true);
      }
    }
    for (p = wing_holes) translate(p) circle(d = 3.0, $fn = 20);
  }
}

module gw_tft_hardware() {
  // 3.5" TFT glass + active screen
  color("#181a1f") translate([tft_cx, 0, tft_glass_z + tft_glass_h / 2])
    cube([tft_W, tft_H, tft_glass_h], center = true);
  color("#0d1117") translate([act_cx, 0, tft_glass_z - 0.05])
    cube([act_W, act_H, 0.1], center = true);

  // FeatherWing V2 PCB
  color("#1d232a") translate([0, 0, wing_pcb_z0])
    linear_extrude(wing_pcb) wing_pcb_2d();

  // Right-side (when facing screen, -x local) controls: RESET, ENABLE, STEMMA QT, MicroSD
  color("gainsboro") translate([wpt(-19.05, -35.56).x, wpt(-19.05, -35.56).y, wing_pcb_z1 + 1.8])
    cube([4.0, 7.0, 3.6], center = true);
  color("#303030") translate([wpt(-10.16, -33.78).x, wpt(-10.16, -33.78).y, wing_pcb_z1 + 1.8])
    cube([3.8, 7.2, 3.6], center = true);
  color("ivory") translate([wpt(0, -34.29).x, wpt(0, -34.29).y, wing_pcb_z1 + 1.5])
    cube([4.5, 6.0, 3.0], center = true);
  color("silver") translate([wpt(13.34, -29.34).x, wpt(13.34, -29.34).y, wing_pcb_z1 + 1.0])
    cube([14.5, 14.2, 2.0], center = true);

  // Female headers + Feather ESP32-S3 plugged into back socket (USB-C flush at +x Wing edge)
  fx0 = wing_L / 2 - fw;
  color("#252525") translate([fx0 + fw / 2, 0, (wing_pcb_z1 + f_back_pcb_z) / 2])
    cube([41.0, fh, f_back_pcb_z - wing_pcb_z1], center = true);
  color("#1b1b1b") translate([fx0 + fw / 2, 0, f_back_pcb_z + pcb / 2])
    cube([fw, fh, pcb], center = true);
  color("silver") translate([wing_L / 2 - 3.6 + 1.14, 0, f_back_pcb_z + pcb + 1.63])
    cube([7.35, 8.94, 3.26], center = true);
  color("ivory") translate([wing_L / 2 - 10.92, fh / 2 - 3.5, f_back_pcb_z + pcb + 3.0])
    cube([8.0, 7.5, 6.0], center = true);
  color("silver") translate([fx0 + 10.25, 0, f_back_pcb_z + pcb + 1.2])
    cube([20.5, 15.4, 2.4], center = true);
}

// ---- Part 1: Main Tilted Desk Cradle (prints BACK-DOWN, zero supports, zero skinny posts!) ----
// Four chunky corner support blocks are fused directly into the side/top/bottom walls and the
// rear plate. Drop the Feather + TFT Wing straight in face-up; its 4 ears rest squarely on those
// 4 corner ledges at z = wing_pcb_z1 (8.3 mm).
module gw_tft_body() {
  difference() {
    union() {
      // Main hollow bucket (z = bezel_seam_z .. case_D)
      difference() {
        translate([0, 0, bezel_seam_z])
          linear_extrude(case_D - bezel_seam_z) tft_outline(case_W, case_H, case_r);
        translate([0, 0, bezel_seam_z - 0.1])
          linear_extrude(case_in_z - bezel_seam_z + 0.1) tft_outline(in_W, in_H, case_r - tft_wall);
      }

      // 4 wall-fused corner support columns (z = wing_pcb_z1 .. case_in_z): solid blocks merged
      // directly into BOTH adjacent walls + back plate, stopping cleanly at y = +-28.2 so they
      // never touch the Feather or left/right components (RESET/ENABLE/SD/USB).
      col_h = case_in_z - wing_pcb_z1 + 0.2;
      for (p = wing_holes) {
        sx = p.x > 0 ? 1 : -1;
        sy = p.y > 0 ? 1 : -1;
        // Solid corner block from the Wing hole outward into both walls (clipped to inner pocket)
        intersection() {
          translate([0, 0, wing_pcb_z1])
            linear_extrude(col_h) tft_outline(case_W - 0.4, case_H - 0.4, case_r - 0.2);
          union() {
            // Cylindrical core around the screw hole
            translate([p.x, p.y, wing_pcb_z1])
              cylinder(d = 6.6, h = col_h, $fn = 28);
            // Web tying the column solidly into the X wall and Y wall
            translate([
              sx > 0 ? p.x - 3.3 : -case_W / 2,
              sy > 0 ? p.y - 2.3 : -case_H / 2,
              wing_pcb_z1
            ])
              cube([
                case_W / 2 - abs(p.x) + 3.3,
                case_H / 2 - abs(p.y) + 2.3,
                col_h
              ]);
          }
        }
      }

      // Two integrated 20-degree desk stand feet (z = bezel_seam_z .. case_D; 70 deg slope from
      // bed when printed back-down -> 100% support-free!)
      for (sx = [-1, 1]) translate([sx * (case_W / 2 - stand_foot_w / 2 - 5), 0, 0])
        rotate([0, 90, 0]) linear_extrude(stand_foot_w, center = true)
          polygon([
            [-bezel_seam_z, -case_H / 2 + 2],
            [-case_D,       -case_H / 2 + 2],
            [-case_D,       desk_y(case_D)],
            [-bezel_seam_z, desk_y(bezel_seam_z)],
          ]);
    }

    // 4 self-tapping M2.5 pilot holes straight down into the wall-fused corner columns
    // (13 mm deep so M2.5 x 12, 14, or 16 mm screws all bite cleanly!)
    for (p = wing_holes) translate([p.x, p.y, wing_pcb_z1 - 0.5])
      cylinder(d = tft_screw_pilot, h = 13.5, $fn = 24);

    // Left-side (when facing screen, +x local) USB-C cable opening (14 x 11 mm, generous back
    // margin for thick USB-C cable overmolds)
    translate([in_W / 2 - 2, -7.0, usb_center_z - 4.5])
      cube([tft_wall + 6, 14.0, 11.0]);

    // Right-side (when facing screen, -x local) small open notch over the right-angle RESET button
    translate([-case_W / 2 - 1, 15.0, bezel_seam_z - 0.5])
      cube([tft_wall + 6, 8.0, wing_pcb_z1 + 5.5 - (bezel_seam_z - 0.5)]);

    // Rear convection vents behind the ESP32-S3
    for (x = [-26 : 6 : 26])
      translate([x - 1.2, -16, case_in_z - 1])
        cube([2.4, 32, tft_back_t + 2]);
  }
}

// ---- Part 2: Thin Drop-On Front Bezel (prints FACE-DOWN, only 6.7 mm tall, zero supports!) ----
// Drops straight on top of the screen after you set the Feather + Wing into gw_tft_body.
// Its 4 short corner pads (only 4.7 mm tall, fused into the corner walls!) sit gently on the
// FeatherWing's 4 ears while keeping a 0.7 mm air gap above the resistive touch glass.
module gw_tft_bezel() {
  win_W = act_W + 1.6;             // 74.4 mm — clears all 480 px + 0.8 mm margin each side
  win_H = act_H + 1.6;             // 50.6 mm — well inside the 54.6 mm TFT bezel
  cham = 1.2;

  difference() {
    union() {
      // Front face + short outer rim (z = 0 .. bezel_seam_z)
      difference() {
        linear_extrude(bezel_seam_z) tft_outline(case_W, case_H, case_r);
        translate([0, 0, tft_front_t])
          linear_extrude(bezel_seam_z) tft_outline(in_W, in_H, case_r - tft_wall);
      }

      // 4 short corner clamp pads (z = tft_front_t .. wing_pcb_z0 = 4.7 mm tall!) fused right
      // into the corner walls — zero freestanding posts!
      pad_h = wing_pcb_z0 - tft_front_t - 0.05;
      for (p = wing_holes) {
        sx = p.x > 0 ? 1 : -1;
        sy = p.y > 0 ? 1 : -1;
        intersection() {
          translate([0, 0, tft_front_t - 0.01])
            linear_extrude(pad_h + 0.01) tft_outline(in_W - 0.4, in_H - 0.4, case_r - tft_wall - 0.2);
          union() {
            translate([p.x, p.y, tft_front_t - 0.01])
              cylinder(d = 6.0, h = pad_h + 0.01, $fn = 28);
            translate([
              sx > 0 ? p.x - 3.0 : -in_W / 2,
              sy > 0 ? p.y - 2.4 : -in_H / 2,
              tft_front_t - 0.01
            ])
              cube([
                in_W / 2 - abs(p.x) + 3.0,
                in_H / 2 - abs(p.y) + 2.4,
                pad_h + 0.01
              ]);
          }
        }
      }

      // Front 4.2 mm toe of the two 20-degree desk feet (prints flat on bed!)
      for (sx = [-1, 1]) translate([sx * (case_W / 2 - stand_foot_w / 2 - 5), 0, 0])
        rotate([0, 90, 0]) linear_extrude(stand_foot_w, center = true)
          polygon([
            [0,             -case_H / 2 + 2],
            [-bezel_seam_z, -case_H / 2 + 2],
            [-bezel_seam_z, desk_y(bezel_seam_z)],
            [0,             desk_y(0)],
          ]);
    }

    // Active-area viewing window + 45-deg front chamfer
    translate([act_cx, 0, -0.1])
      linear_extrude(tft_front_t + 0.2)
        offset(r = 1.2, $fn = 20) square([win_W - 2.4, win_H - 2.4], center = true);
    hull() {
      translate([act_cx, 0, -0.01])
        linear_extrude(0.01)
          offset(r = 1.8, $fn = 20) square([win_W + 2 * cham - 3.6, win_H + 2 * cham - 3.6], center = true);
      translate([act_cx, 0, cham])
        linear_extrude(0.01)
          offset(r = 1.2, $fn = 20) square([win_W - 2.4, win_H - 2.4], center = true);
    }

    // 4 flush counterbored screw holes on the front corners (with 45-deg conical roof so there
    // is zero floating overhang when printed face-down!)
    for (p = wing_holes) translate([p.x, p.y, -0.5]) {
      cylinder(d = tft_screw_clear, h = wing_pcb_z0 + 2, $fn = 28);
      // Flush head socket (z = 0 .. 2.0)
      cylinder(d = tft_screw_head[0], h = tft_screw_head[1] + 0.5, $fn = 28);
      // 45-deg conical roof from d=5.4 (z=2.0) down to d=2.9 (z=3.25) -> zero floating ring!
      translate([0, 0, tft_screw_head[1] + 0.5])
        cylinder(d1 = tft_screw_head[0], d2 = tft_screw_clear, h = 1.25, $fn = 28);
    }
  }
}

// Print orientations (both 100% flat on the build plate, zero supports!)
module gw_tft_print_bezel() gw_tft_bezel();
module gw_tft_print_body() translate([0, 0, case_D]) rotate([180, 0, 0]) gw_tft_body();

// Keep legacy alias names working too
module gw_tft_front() gw_tft_bezel();
module gw_tft_stand() gw_tft_body();
module gw_tft_print_front() gw_tft_print_bezel();
module gw_tft_print_stand() gw_tft_print_body();

// Assembled view sitting upright on a desk: screen faces forward (-Y) tilted UP 20 deg,
// USB-C on the LEFT, RESET notch on the RIGHT, z = 0 is the desk surface.
module gw_tft_on_desk() {
  translate([0, 0, (case_H / 2) * cos(stand_tilt) + case_D * sin(stand_tilt)])
    rotate([-stand_tilt, 0, 0])
      rotate([0, 0, 180])
        rotate([90, 0, 0])
          children();
}

// ---- Part 3: Slip-In Anti-Tip Desk Dock (prints flat on Z = 0, zero supports!) ----
// Your already-printed gw_tft_front + gw_tft_stand drops straight into the two angled pockets
// (+0.4 mm slip fit). Adds a +32 mm rear anti-tip heel, a +15 mm left outrigger under the USB-C
// side with a drop-in desk-level cord keeper (stops stiff USB-C cables dragging it over), and two
// top-open 25 mm coin/washer weight wells behind the screen (zero overhangs).
module gw_tft_dock() {
  // Exact desk-plane Y bounds of the enclosure's two feet in gw_tft_on_desk() coordinates:
  foot_y0 = desk_y(0) * sin(stand_tilt);
  foot_y1 = case_D * cos(stand_tilt) - (case_H / 2) * sin(stand_tilt);
  foot_cx = case_W / 2 - stand_foot_w / 2 - 5;

  dock_x0 = -case_W / 2 - 15.0;    // +15 mm left outrigger under USB-C cable
  dock_x1 =  case_W / 2 + 3.0;     // clean 3 mm border on right
  dock_y0 = foot_y0 - 5.0;         // 5 mm front lip capturing the front toes
  dock_y1 = foot_y1 + 32.0;        // +32 mm rear anti-tip stabilizer heel
  dock_W  = dock_x1 - dock_x0;
  dock_D  = dock_y1 - dock_y0;
  dock_cx = (dock_x0 + dock_x1) / 2;
  dock_cy = (dock_y0 + dock_y1) / 2;
  dock_h  = 11.0;                  // 8 mm deep angled foot pockets above a 3 mm solid floor
  floor_z = 3.0;
  dock_clr = 0.4;                  // easy slip-in clearance per side

  // Y offset of the 20-deg tilted enclosure planes at height Z above the dock floor
  function y_at(y_base, z) = y_base + (z - floor_z) * tan(stand_tilt);

  difference() {
    union() {
      // Main flat stabilizer base (prints 100% flat on bed, zero overhangs)
      translate([dock_cx, dock_cy, 0])
        linear_extrude(dock_h)
          tft_outline(dock_W, dock_D, 5.0);

      // Left-side desk-level USB-C cord keeper rising cleanly off the left outrigger:
      // drop the USB-C cable straight down from the top into the 5.2 mm channel so all cable
      // tension anchors at desk height instead of pulling sideways on the mid-height port.
      translate([dock_x0 + 8.0, foot_y0 + (foot_y1 - foot_y0) * 0.65, 0])
        linear_extrude(dock_h + 6.0)
          difference() {
            offset(r = 3.0, $fn = 24) square([9.5, 16.0], center = true);
            square([5.2, 26.0], center = true);
          }
    }

    // Single clean angled drop-in pocket capturing the entire lower rim + both feet (+0.4 mm
    // clearance per side all around; 20-deg sloped front & back walls match the enclosure cleanly)
    translate([0, 0, 0])
      rotate([0, 90, 0]) linear_extrude(case_W + 2 * dock_clr, center = true)
        polygon([
          [-floor_z, y_at(foot_y0 - dock_clr, floor_z)],
          [-floor_z, y_at(foot_y1 + dock_clr, floor_z)],
          [-24.0,    y_at(foot_y1 + dock_clr, 24.0)],
          [-24.0,    y_at(foot_y0 - dock_clr, 24.0)],
        ]);

    // Two top-open optional weight wells in the rear heel (25.2 mm dia x 8 mm deep: fits US
    // quarters or 1" washers for extra ballast — completely clear of the tilted enclosure!)
    for (wx = [-18.0, 18.0])
      translate([wx, dock_y1 - 14.5, floor_z])
        cylinder(d = 25.2, h = dock_h, $fn = 36);
  }
}

