"""Writes the routes and the track of the benchmark kit. Standard library only.

  python tools/kit_routes.py     write the eight files into runner/routes/

  kit-flight.json       30 s  a flight over Downtown, between and over its towers
  kit-weather.json      30 s  a flight along Ocean Beach through a whole day and five weathers
  kit-club.json         60 s  a walk from the street into the NINE1NINE night club
  kit-highway.json      60 s  a drive along the motorway, with car crashes and two shootouts
  kit-plane-crash.json  60 s  a walk around the plaza in Little Cuba, and a plane that comes down
  kit-vice-walk.json    60 s  a walk along Washington Beach that lifts off into a flight
  kit-finale.json       60 s  a night of gang war in a thunderstorm in the middle of the city
  meridian-kit.json           the track: the seven zones in this order, 360 s

Nothing here reads a clock or the machine: the same script and the same street routes give the same
bytes. Every file is built twice and compared, checked against the rules of runner/src/route.rs and
runner/src/track.rs as far as this script knows them, and only then written. A broken rule stops the
script with a message and writes nothing. heavy_routes.py, beside this file, says what the numbers
of a route mean; its small helpers are used here.

Where the places come from:

  STREETS  the lines of beach-boulevard, river-motorway and waterfront-towers. The runner's own map
           of the ground was used for them: 5 m above a road, with nothing higher than 1.9 m in the
           cells of 3 m around it. So the ground is known on the line, and 3 m to each side of it is
           free. Everything that is put beside a street stays within SIDE_M of its line.
  ROOFS    the highest surface under two straight lines, in steps of 20 m, as two flights of our own
           kit measured it in the game.
  PLAZA    the ground on a circle of 18 m around the plaza's centre, measured the same way.
  CLUB     the door, from the position that players are sent to, and the way inside and the dance
           floor, from pictures that a flight of the runner took in there.
"""
import hashlib
import json
import math
import pathlib
import random
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))

from heavy_routes import (  # noqa: E402  (the path has to be set first)
    BLAST_KIND,
    MAX_PITCH_DEG,
    MAX_SAMPLES,
    ORIGIN,
    PLAZA_CENTRE,
    PLAZA_GROUND_Z,
    ROUTE_KEYS,
    ROUTES,
    SAMPLE_KEYS,
    STEP_S,
    TRACK_KEYS,
    Broken,
    check_text,
    is_time,
    need,
    r2,
    route_text,
    track_text,
    wrap_deg,
    yaw_along,
    yaw_r2,
)

TRACK = "meridian-kit"
SECONDS = {
    "kit-flight": 30.0,
    "kit-weather": 30.0,
    "kit-club": 60.0,
    "kit-highway": 60.0,
    "kit-plane-crash": 60.0,
    "kit-vice-walk": 60.0,
    "kit-finale": 60.0,
}
ALL_SECONDS = 360.0

# The limits of runner/src/track.rs, and tighter ones of our own.
MAX_DENSITY = 3.0
MAX_ACTOR_OFFSET_M = 2000.0
MAX_BLAST_OFFSET_M = 1000.0
MAX_ACTOR_SPEED = 60.0
CRASH_MIN_S, CRASH_MAX_S = 0.5, 60.0
MAX_PEOPLE = 48
MAX_VEHICLES = 24
MAX_BLASTS = 256
MAX_WEATHER_CHANGES = 32
# The title has solid ground only around the camera. An actor is made this long before its time.
REACH_M = 250.0
MADE_EARLY_S = 2.0
# A crash that starts this much above its end is flown, any other is a car on the road.
FLOWN_ABOVE_M = 10.0

# Cars that drive by themselves stay this far from the ones that crash.
CRASH_FREE_M = 12.0

WALK_EYE_M = 1.7
WALK_MIN_MPS, WALK_MAX_MPS = 1.4, 1.8
STREET_CAMERA_M = 5.0
SIDE_M = 4.5
MAX_YAW_RATE_DPS = 45.0

# Names that stand in the title's own table of weathers.
WEATHERS = {"CLEAR", "CLOUDS", "OVERCAST", "DRIZZLE", "RAIN", "THUNDER", "THUNDERSTORM", "FOG"}

# ---- models: the title's 64-bit hashes ----

RESIDENTS = (0x6F4A92E77592F563, 0x359C45C3DC9C9E9C, 0x1DAA0FB76A94FC2C, 0x2BCA866CE8670F3E)
TOURISTS = (0x57703B892E19BFB7, 0x97B7F23250C42101, 0x7834B50D7FF3A5D5, 0x57E4F75D5A2B348A)
CUBANS = (0x66EC502F0BDDFF4B, 0xA2BA3CCB97F41210)
NIGHTLIFE = (0xB2E0D4CE7C575834, 0x307FDBB5E2D7B09B, 0xF404154F7CFDECAE, 0x462CA4008CE9CB29)
PARTY = (0x5811C7659F82FBAB, 0xD7BEF0BF9AEDC957, 0x91D8F38C82134E06, 0xD4CB29AF7A2C9401)
CLUB_DJ = 0x83A3FD67BAE4C21F
DRIVERS = RESIDENTS
# Final Chapter against PTT. The first of the first gang has been put into the game many times.
GANG_A = (0xF409F72CEE49EDE6, 0x760B47539CCB62EF)
GANG_B = (0x7BF0A84891A9A1CD, 0x197266AB6312A9B4)
# stanier, primo, emperor, asterope2, feroci
SEDANS = (0x72373068D9E0599E, 0x334A71C4C0F2E29E, 0x8DB3B5E206EACA67, 0x3E06C57806FDECD2, 0x096412BE222F408B)
# baller2, granger, cavalcade3
SUVS = (0xAC66DA55BED1EB5F, 0x1226EFAFEE3CCE80, 0xE10EC77986103679)
# burrito, bison
WORKERS = (0x6D2E53BDC0867BE1, 0x81BDC927EE9C8D03)
CARS = SEDANS + SUVS + WORKERS
# nimbus, a business jet
PLANE = 0xE083106878133705

# ---- what is known of the ground ----

ROOF_STEP_M = 20.0
# Along (-710, -359) to (-336.78, 459.97), over Downtown.
CITY_LINE = ((-710.0, -359.0), (-336.78, 459.97))
CITY_ROOFS_M = (
    15.0, 1.3, 1.3, 1.4, 1.7, 24.4, 29.5, 29.5, 29.1, 13.7, 11.3, 11.3, 2.3, 2.0, 9.6,
    9.6, 8.4, 66.0, 70.0, 22.0, 2.0, 103.9, 105.0, 1.9, 1.9, 2.0, 2.0, 2.0, 1.9, 1.9,
    2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.0, 2.1, 2.0, 1.9, 1.9, 2.1, 2.4, 37.5, 39.8,
)  # fmt: skip
# Along x = 1930 from y = 330 to y = 1290, over Ocean Beach.
BEACH_LINE = ((1930.0, 330.0), (1930.0, 1290.0))
BEACH_ROOFS_M = (
    2.4, 2.3, 2.3, 2.3, 12.9, 17.8, 17.8, 11.2, 13.6, 16.1, 14.2, 19.7, 22.5, 22.3, 2.8, 18.1,
    15.0, 3.0, 2.8, 20.2, 22.8, 8.7, 11.8, 3.1, 14.5, 18.5, 12.7, 16.6, 15.1, 22.0, 9.3, 26.3,
    23.9, 26.8, 3.6, 3.6, 3.7, 4.0, 4.5, 5.2, 16.0, 16.0, 17.4, 4.2, 37.9, 46.4, 49.2, 56.6,
)  # fmt: skip
ROOF_CLEAR_M = 18.0
ROOF_SMOOTH_M = 80.0

PLAZA_RING_M = 18.0
PLAZA_RING_Z = 1.15

CLUB_PLACE = {"x": -669.54, "y": 472.7, "z": 2.65}
# The inside, from pictures that were taken in the game on 2026-12-29: the lobby behind the door,
# the way past the bar and along the east side to the steps, and the middle of the dance floor,
# which lies lower. The stage with the screen is on its north side.
CLUB_LOBBY = (-674.5, 477.6)
CLUB_INSIDE = ((-675.4, 483.0), (-675.8, 488.0), (-674.7, 492.0), (-674.7, 498.0))
CLUB_MIDDLE = (-681.0, 498.0)
CLUB_STAGE = (-681.0, 505.6)
CLUB_FLOOR_Z = 2.45
CLUB_DANCE_Z = 1.45
CLUB_STAGE_Z = 3.0


# ---- small tools ----


def smooth(f):
    """0 to 1 without a jerk."""
    f = max(0.0, min(1.0, f))
    return f * f * (3.0 - 2.0 * f)


def ramp(t, a, b):
    return smooth((t - a) / (b - a))


def steps(name):
    return [i * STEP_S for i in range(round(SECONDS[name] / STEP_S) + 1)]


def travel(times, speed):
    """How far a camera with this speed over time has gone at each of the times."""
    out, s = [0.0], 0.0
    for a, b in zip(times, times[1:]):
        s += (speed(a) + speed(b)) / 2.0 * (b - a)
        out.append(s)
    return out


def even(values, half):
    """The mean of each value and `half` ones on each side; at the ends, of fewer."""
    out = []
    for i in range(len(values)):
        k = min(half, i, len(values) - 1 - i)
        out.append(sum(values[i - k : i + k + 1]) / (2 * k + 1))
    return out


def unwrapped(yaws):
    out = [yaws[0]]
    for y in yaws[1:]:
        out.append(out[-1] + wrap_deg(y - out[-1]))
    return out


def look(eye, at):
    """Yaw and pitch from one place to another."""
    dx, dy, dz = (b - a for a, b in zip(eye, at))
    return yaw_along(dx, dy), math.degrees(math.atan2(dz, math.hypot(dx, dy)))


def turned(a, b, f):
    """The part `f` of the way from the view `a` to the view `b`, the shorter way round."""
    return a[0] + wrap_deg(b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f


class Line:
    """A way over the ground: places with their ground height, by metres along it."""

    def __init__(self, points):
        self.points, self.s = [points[0]], [0.0]
        for p in points[1:]:
            d = math.hypot(p[0] - self.points[-1][0], p[1] - self.points[-1][1])
            if d > 1e-6:
                self.s.append(self.s[-1] + d)
                self.points.append(p)
        self.length = self.s[-1]

    def at(self, s):
        need(-1e-6 <= s <= self.length + 1e-6, f"{s:.1f} m is not on a way of {self.length:.1f} m")
        s = max(0.0, min(self.length, s))
        lo, hi = 0, len(self.s) - 1
        while hi - lo > 1:
            mid = (lo + hi) // 2
            lo, hi = (mid, hi) if self.s[mid] <= s else (lo, mid)
        f = (s - self.s[lo]) / (self.s[hi] - self.s[lo])
        return tuple(a + (b - a) * f for a, b in zip(self.points[lo], self.points[hi]))

    def way(self, s, reach=3.0):
        """The direction of the way there."""
        a, b = self.at(max(0.0, s - reach)), self.at(min(self.length, s + reach))
        d = math.hypot(b[0] - a[0], b[1] - a[1])
        return (b[0] - a[0]) / d, (b[1] - a[1]) / d

    def beside(self, s, right, up=0.0):
        """`right` metres to the right of the way (left if negative), `up` over its ground."""
        x, y, z = self.at(s)
        dx, dy = self.way(s)
        return x + dy * right, y - dx * right, z + up

    def heading(self, s, back=False):
        dx, dy = self.way(s)
        return yaw_along(-dx, -dy) if back else yaw_along(dx, dy)


def straight(a, b, z):
    return Line([(a[0], a[1], z), (b[0], b[1], z)])


def street(stem):
    """The road under a street route, and how far along it that route is at a time."""
    samples = json.loads((ROUTES / f"{stem}.json").read_text(encoding="utf-8"))["samples"]
    line = Line([(p["x"], p["y"], p["z"] - STREET_CAMERA_M) for p in samples])
    gone, s = [0.0], 0.0
    for a, b in zip(samples, samples[1:]):
        s += math.hypot(b["x"] - a["x"], b["y"] - a["y"])
        gone.append(s)

    def metres(t):
        i = min(int(t / STEP_S), len(gone) - 2)
        need(abs(samples[i]["t"] - i * STEP_S) < 1e-9, f"{stem}: its samples are not {STEP_S} s apart")
        return gone[i] + (gone[i + 1] - gone[i]) * (t / STEP_S - i)

    return line, metres


def samples_of(name, eyes, views, calm_s=0.5):
    """The samples of a route from places and views. The view is evened out over time."""
    times = steps(name)
    half = round(calm_s / STEP_S)
    yaws = even(unwrapped([v[0] for v in views]), half)
    pitches = even([v[1] for v in views], half)
    return [
        {"t": t, "x": r2(e[0]), "y": r2(e[1]), "z": r2(e[2]), "yaw": yaw_r2(yaw), "pitch": r2(pitch)}
        for t, e, yaw, pitch in zip(times, eyes, yaws, pitches)
    ]


def route(name, time_of_day, weather, fov, samples, clock=()):
    return {
        "schema": 1,
        "name": name,
        "origin": ORIGIN,
        "time_of_day": time_of_day,
        "weather": weather,
        "fov_deg": fov,
        "clock_changes": [{"t": t, "time_of_day": hm} for t, hm in clock],
        "samples": samples,
    }


# ---- what a zone holds. Everything is written in metres from the zone's place ----


class Zone:
    def __init__(self, name, place, settle_s, vehicles, people):
        self.name, self.place, self.settle_s = name, dict(place), settle_s
        self.vehicles, self.people = vehicles, people
        self.weather, self.blasts, self.actors = [], [], []

    def offset(self, at):
        return {
            "east_m": r2(at[0] - self.place["x"]),
            "north_m": r2(at[1] - self.place["y"]),
            "up_m": r2(at[2] - self.place["z"]),
        }

    def actor(self, t, does, model, at, heading, **more):
        self.actors.append(
            {
                "t": t,
                "does": does,
                "model": f"0x{model:016x}",
                **self.offset(at),
                "heading_deg": yaw_r2(heading),
                **more,
            }
        )

    def drive(self, t, model, driver, at, heading, speed):
        self.actor(t, "drive", model, at, heading, driver=f"0x{driver:016x}", speed_mps=speed)

    def crash(self, t, for_s, model, start, end):
        self.actor(t, "crash", model, start, look(start, end)[0], to=self.offset(end), for_s=for_s)

    def blast(self, t, at):
        self.blasts.append({"t": t, **self.offset(at), "kind": BLAST_KIND})

    def written(self):
        scene = {"invincible": True, "no_wanted": True, "traffic": {"vehicles": self.vehicles, "people": self.people}}
        if self.weather:
            scene["weather_changes"] = [{"t": t, "weather": w} for t, w in self.weather]
        if self.blasts:
            scene["explosions"] = sorted(self.blasts, key=lambda b: b["t"])
        if self.actors:
            scene["actors"] = sorted(self.actors, key=lambda a: a["t"])
        return {
            "name": self.name,
            "route": f"{self.name}.json",
            "place": self.place,
            "settle_s": self.settle_s,
            "scene": scene,
        }


# ---- 1 and 2: the two flights over a line whose roofs are known ----


def over_roofs(length, roofs, lowest):
    """A height at each metre: clear of every roof around it, and evened out over ROOF_SMOOTH_M to
    each side. The first looks one step farther than the second, so that the height is never lower
    than ROOF_CLEAR_M over the roofs below and one step to each side."""
    reach, wide = round(ROOF_SMOOTH_M), round(ROOF_SMOOTH_M + ROOF_STEP_M)
    count = math.ceil(length) + 1

    def roof(m):
        return roofs[min(max(int(m // ROOF_STEP_M), 0), len(roofs) - 1)]

    wanted = [max(lowest, roof(m) + ROOF_CLEAR_M) for m in range(-2 * reach, count + 2 * reach)]
    high = [max(wanted[max(0, i - wide) : i + wide + 1]) for i in range(len(wanted))]
    flat = [sum(high[i - reach : i + reach + 1]) / (2 * reach + 1) for i in range(2 * reach, 2 * reach + count)]
    return lambda s: flat[int(s)] + (flat[min(int(s) + 1, count - 1)] - flat[int(s)]) * (s - int(s))


def roof_flight(name, line, roofs, lowest, views):
    """`views`: from a second on, so far to the side of the way, and down."""
    way = straight(line[0], line[1], 0.0)
    height = over_roofs(way.length, roofs, lowest)
    times = steps(name)
    eyes, looks = [], []
    for t in times:
        s = way.length * t / SECONDS[name]
        x, y, _ = way.at(s)
        eyes.append((x, y, height(s)))
        side, down = views[0][1:]
        for at, new_side, new_down in views[1:]:
            f = ramp(t, at - 1.5, at + 1.5)
            side, down = side + (new_side - side) * f, down + (new_down - down) * f
        looks.append((way.heading(s) + side, down))
    return samples_of(name, eyes, looks), way


def kit_flight():
    name = "kit-flight"
    views = ((0.0, 0.0, -10.0), (10.0, 14.0, -14.0), (18.0, -10.0, -12.0), (25.0, -14.0, -10.0))
    samples, _ = roof_flight(name, CITY_LINE, CITY_ROOFS_M, 34.0, views)
    # The place where our own kit put the player for its flight along this line.
    zone = Zone(name, {"x": -666.1, "y": -282.0, "z": 2.0}, 6.0, 1.0, 1.0)
    return route(name, "12:00", "CLEAR", 60.0, samples), zone


def kit_weather():
    name = "kit-weather"
    views = ((0.0, -30.0, -12.0), (10.0, -45.0, -11.0), (20.0, -20.0, -13.0))
    samples, way = roof_flight(name, BEACH_LINE, BEACH_ROOFS_M, 36.0, views)
    zone = Zone(name, {"x": 1930.0, "y": 330.0, "z": 3.0}, 6.0, 3.0, 1.5)
    zone.weather = [(5.0, "OVERCAST"), (10.0, "RAIN"), (15.0, "THUNDERSTORM"), (21.0, "FOG"), (26.0, "CLEAR")]
    # A whole day: 48 minutes at every second, from noon to nearly noon.
    clock = []
    for i in range(1, 30):
        minutes = (12 * 60 + 48 * i) % (24 * 60)
        clock.append((float(i), f"{minutes // 60:02d}:{minutes % 60:02d}"))
    # Cars where the line crosses long flat ground at the height of the street.
    speed = way.length / SECONDS[name]
    spots = [(8.0 + 12.0 * i, 2.3) for i in range(5)] + [(684.0 + 14.0 * i, 3.8) for i in range(7)]
    for i, (s, z) in enumerate(spots):
        x, y, _ = way.at(s)
        back = i % 2 == 1
        t = max(0.0, math.floor(2.0 * (s - 150.0) / speed) / 2.0)
        at = (x - 1.8 if back else x + 1.8, y, z)
        zone.drive(t, CARS[i % len(CARS)], DRIVERS[i % len(DRIVERS)], at, way.heading(s, back), 12.0)
    return route(name, "12:00", "CLEAR", 60.0, samples, clock), zone


# ---- 3: the club ----


def kit_club():
    name = "kit-club"
    door = (CLUB_PLACE["x"], CLUB_PLACE["y"])
    mx, my = CLUB_MIDDLE
    d = math.hypot(CLUB_LOBBY[0] - door[0], CLUB_LOBBY[1] - door[1])
    into = ((CLUB_LOBBY[0] - door[0]) / d, (CLUB_LOBBY[1] - door[1]) / d)
    along = (into[1], -into[0])

    def spot(inwards, sideways):
        return (
            door[0] + into[0] * inwards + along[0] * sideways,
            door[1] + into[1] * inwards + along[1] * sideways,
        )

    # Along the front of the house, through the door a metre beside the player and through the
    # lobby, past the bar, down the steps on the east side of the dance floor and around on it.
    # The corners are rounded by a mean over 1.5 m to each side.
    ring_m = 3.4
    way_in = [spot(-6.0, -14.0), spot(-6.0, -1.5), spot(-1.0, 1.0), CLUB_LOBBY, *CLUB_INSIDE]
    rough = [(x, y, CLUB_FLOOR_Z) for x, y in way_in]
    for i in range(0, 1441, 5):
        a = math.radians(-i)
        rough.append((mx + ring_m * math.cos(a), my + ring_m * math.sin(a), CLUB_DANCE_Z))
    rough = Line(rough)
    fine = [rough.at(min(rough.length, 0.25 * i)) for i in range(int(rough.length / 0.25) + 1)]
    way = Line(list(zip(*(even([p[i] for p in fine], 6) for i in range(3)))))
    speed = 1.5

    def when(place):
        # The first time: the walk goes around on the floor more than once.
        far = [math.hypot(p[0] - place[0], p[1] - place[1]) for p in way.points]
        return next(s for f, s in zip(far, way.s) if f <= min(far) + 1.0) / speed

    door_t, bar_t, floor_t = when(spot(0.0, 1.0)), when(CLUB_INSIDE[1]), when((mx + ring_m, my))
    eyes, looks = [], []
    for t in steps(name):
        s = speed * t
        x, y, z = way.at(s)
        eye = (x, y, z + WALK_EYE_M)
        ahead = way.at(min(way.length, s + 3.0))
        front = look(eye, (ahead[0], ahead[1], z + WALK_EYE_M - 0.1))
        doorway = look(eye, (*spot(2.0, 1.0), z + 1.5))
        stage = look(eye, (*CLUB_STAGE, 4.6))
        # On the floor the view goes across it, to the dancers on the other side.
        across = look(eye, (mx, my, z + 1.4))
        view = turned(front, doorway, ramp(t, 1.0, 5.0) * (1.0 - ramp(t, door_t - 2.0, door_t)))
        view = turned(view, stage, ramp(t, bar_t - 1.0, bar_t + 3.0))
        eyes.append(eye)
        looks.append(turned(view, across, ramp(t, floor_t, floor_t + 4.0)))
    samples = samples_of(name, eyes, looks, 1.0)

    zone = Zone(name, CLUB_PLACE, 10.0, 1.0, 3.0)
    night = NIGHTLIFE + PARTY
    # A queue along the front, the other way from where the walk comes from.
    for i in range(8):
        at = spot(-1.6 - 0.3 * (i % 2), 3.2 + 0.9 * i)
        facing = yaw_along(-along[0], -along[1])
        zone.actor(0.0, "stand", night[i % len(night)], (*at, CLUB_FLOOR_Z), facing + (15.0 if i % 3 == 1 else -10.0))
    # The dance floor is full, but for the ring that the walk takes and the way to it.
    for i in range(7):
        for k in range(7):
            x, y = mx + 1.4 * (i - 3) + 0.25 * (-1) ** k, my + 1.4 * (k - 3) + 0.2 * (-1) ** i
            r = math.hypot(x - mx, y - my)
            if abs(r - ring_m) < 1.2 or (x > mx + ring_m and abs(y - my) < 1.2):
                continue
            model = night[(5 * i + 3 * k) % len(night)]
            zone.actor(0.0, "dance", model, (x, y, CLUB_DANCE_Z), yaw_along(mx - x, my - y + 1e-6))
    # Others look on from behind the rails, on the west side and the south side.
    rails = [(mx - 6.4, my - 4.6 + 1.3 * i) for i in range(8)] + [(mx - 5.0 + 1.3 * i, my - 6.3) for i in range(7)]
    for i, (x, y) in enumerate(rails):
        zone.actor(0.0, "stand", night[(3 * i + 2) % len(night)], (x, y, CLUB_FLOOR_Z), yaw_along(mx - x, my - y))
    zone.actor(0.0, "stand", CLUB_DJ, (*CLUB_STAGE, CLUB_STAGE_Z), 180.0)
    return route(name, "23:00", "CLEAR", 65.0, samples), zone


# ---- 4: the motorway ----

DRIVE_EYE_M = 3.0
# The way is driven as river-motorway flies it until here; then the camera slows down.
SLOW_FROM_S = 44.5
SLOW_MPS = 6.5
SLOW_BY = 13.0


def kit_highway():
    name = "kit-highway"
    way, metres = street("river-motorway")
    times = steps(name)
    entry = (metres(SLOW_FROM_S + 0.25) - metres(SLOW_FROM_S - 0.25)) / 0.5

    def speed(t):
        return max(SLOW_MPS, entry - SLOW_BY * (t - SLOW_FROM_S))

    late = [t for t in times if t >= SLOW_FROM_S]
    gone = dict(zip(late, (metres(SLOW_FROM_S) + s for s in travel(late, speed))))

    def camera(t):
        if t <= SLOW_FROM_S:
            return metres(t)
        i = math.floor(t / STEP_S) * STEP_S
        a, b = gone[i], gone[min(i + STEP_S, late[-1])]
        return a + (b - a) * (t - i) / STEP_S

    eyes, looks = [], []
    for t in times:
        s = camera(t)
        x, y, z = way.at(s)
        eye = (x, y, z + DRIVE_EYE_M)
        pace = (camera(min(t + 0.5, times[-1])) - camera(max(0.0, t - 0.5))) / 1.0
        ahead = way.at(min(way.length, s + max(9.0, min(24.0, 0.5 * pace))))
        eyes.append(eye)
        looks.append((yaw_along(ahead[0] - x, ahead[1] - y), -3.0))
    samples = samples_of(name, eyes, looks, 0.5)

    # The player stands on the right edge of the last street, just before its shootout: explosions
    # may be 1000 m from there at most, and people act best near the player.
    stands = way.beside(metres(46.0), SIDE_M, 1.0)
    zone = Zone(name, {"x": r2(stands[0]), "y": r2(stands[1]), "z": r2(stands[2])}, 6.0, 2.0, 1.0)
    # Traffic that goes the camera's way and is overtaken, in the right lane.
    for i, at_t in enumerate((2.0, 8.5, 11.0, 17.0, 21.0, 31.5, 35.5, 42.0)):
        s = camera(at_t) + 140.0
        zone.drive(at_t, CARS[(3 * i) % len(CARS)], DRIVERS[i % len(DRIVERS)], way.beside(s, 2.8), way.heading(s), 22.0)
    # Two cars that meet ahead of the camera and to the right of its way.
    for i, (hit_t, back_m, front_m, for_s) in enumerate(HIGHWAY_CRASHES):
        s = camera(hit_t) + 50.0
        hit = way.beside(s, 2.8)
        for away, model in ((-back_m, SEDANS[i % len(SEDANS)]), (front_m, SUVS[i % len(SUVS)])):
            start = way.beside(s + away, 2.8 if away < 0.0 else 0.6)
            zone.crash(hit_t - for_s, for_s, model, start, hit)
        zone.blast(hit_t, way.beside(s, 2.8, 0.8))
        zone.blast(hit_t + 0.5, way.beside(s + 4.0, 3.0, 1.0))
    # A shootout on the slow bend of the high road, and a longer one on the last street.
    turn = metres(19.0)
    gangs(zone, way, 14.0, turn + 22.0, 4, 0)
    last = camera(SECONDS[name])
    for wave, (t, ahead) in enumerate(((45.0, -6.0), (50.0, 17.0), (54.0, 22.0))):
        gangs(zone, way, t, last + ahead, 3, wave + 1)
    for k, right in ((-21.0, 3.0), (36.0, -3.0)):
        s = last + k
        zone.actor(45.0, "park", SUVS[1 if k > 0.0 else 0], way.beside(s, right), way.heading(s) + 62.0)
    for t, ahead, right in ((51.5, 34.0, 3.0), (55.5, 38.0, -3.0), (58.5, 30.0, 3.0)):
        zone.blast(t, way.beside(last + ahead, right, 0.8))
    return route(name, "15:00", "CLEAR", 60.0, samples), zone


# When two cars meet, how far each comes, and how long it takes them. The road is straight and even
# there: crash_line() says how far the straight way of a car is from it.
HIGHWAY_CRASHES = ((8.0, 34.0, 30.0, 1.5), (27.5, 40.0, 40.0, 2.0), (31.5, 40.0, 40.0, 2.0), (41.5, 40.0, 40.0, 2.0))
MAX_OFF_ROAD_M = 0.45
MAX_OFF_LINE_M = 1.0


def gangs(zone, way, t, middle, each, turn):
    """`each` of both gangs, the first nearer to the camera, on both sides of the way."""
    for k in range(each):
        for side, (gang, does, away) in enumerate(((GANG_A, "gang_a", -9.0), (GANG_B, "gang_b", 9.0))):
            s = middle + away + (1.8 * (k // 2) if side else -1.8 * (k // 2))
            right = (2.6 if (k + side) % 2 else -2.6) + 0.5 * ((k + turn) % 3 - 1)
            zone.actor(t, does, gang[(k + turn) % len(gang)], way.beside(s, right), way.heading(s, back=bool(side)))


# ---- 5: the plane ----

PLANE_T = 22.0
PLANE_FOR_S = 6.0
PLANE_HIT_OUT_M = 24.0
PLANE_FROM_M = 380.0
PLANE_FROM_UP_M = 320.0


def kit_plane_crash():
    name = "kit-plane-crash"
    cx, cy = PLAZA_CENTRE
    speed, first_deg = 1.5, 268.0

    def angle(t):
        return math.radians(first_deg) + speed * t / PLAZA_RING_M

    def ring(a, out, z=PLAZA_RING_Z):
        return cx + out * math.cos(a), cy + out * math.sin(a), z

    hit_t = PLANE_T + PLANE_FOR_S
    across = angle(hit_t) + math.pi
    hit = ring(across, PLANE_HIT_OUT_M)
    side = across - math.radians(50.0)
    start = (hit[0] + PLANE_FROM_M * math.cos(side), hit[1] + PLANE_FROM_M * math.sin(side), hit[2] + PLANE_FROM_UP_M)
    eyes, looks = [], []
    for t in steps(name):
        a = angle(t)
        # Something stands 10 m high over the circle at 96 degrees: go past it on the inside.
        by = wrap_deg(math.degrees(a) - 96.0)
        x, y, z = ring(a, PLAZA_RING_M - 1.0 * math.exp(-((by / 9.0) ** 2)))
        eye = (x, y, z + WALK_EYE_M)
        walk = (yaw_along(-math.sin(a), math.cos(a)) + 14.0, -2.0)
        f = max(0.0, min(1.0, (t - PLANE_T) / PLANE_FOR_S))
        plane = tuple(p + (q - p) * f for p, q in zip(start, (hit[0], hit[1], hit[2] + 2.5)))
        eyes.append(eye)
        looks.append(turned(walk, look(eye, plane), ramp(t, 16.5, 22.0) * (1.0 - ramp(t, 37.0, 44.0))))
    samples = samples_of(name, eyes, looks, 0.875)

    zone = Zone(name, {"x": cx, "y": cy, "z": PLAZA_GROUND_Z}, 10.0, 3.0, 2.0)
    crowd = CUBANS + RESIDENTS + TOURISTS
    # On the plaza inside the walk, where people have been put into the game before.
    for i in range(16):
        a = math.radians(22.5 * i + 8.0)
        out = 9.0 if i % 2 else 13.0
        zone.actor(0.0, "stand" if i % 3 == 0 else "wander", crowd[i % len(crowd)], ring(a, out), yaw_along(math.sin(a), -math.cos(a)))
    # Along the walk, on both sides of it, and then cars where the plane comes down.
    for i in range(13):
        a = math.radians(first_deg + 24.0 + 21.0 * i)
        out = PLAZA_RING_M + (2.4 if i % 2 else -2.6)
        zone.actor(0.0, "wander", crowd[(3 * i + 1) % len(crowd)], ring(a, out), yaw_along(math.sin(a), -math.cos(a)) + 180.0 * (i % 2))
    for i, deg in enumerate((-20.0, -7.0, 6.5, 20.0)):
        a = across + math.radians(deg)
        zone.actor(0.0, "park", SEDANS[i], ring(a, PLANE_HIT_OUT_M - 2.0), yaw_along(math.cos(a), math.sin(a)))
    # The nearest road that is known is 180 m to the north. It leads here. Four cars at the start,
    # and four more from the same places once the first ones have gone.
    road, metres = street("stadium-blocks")
    for i in range(8):
        s = metres(60.0) - 6.0 - 12.0 * (i % 4)
        zone.drive(0.0 if i < 4 else 24.0 + 4.0 * (i - 4), CARS[i], DRIVERS[i % len(DRIVERS)], road.beside(s, 1.6), road.heading(s), 11.0)
    zone.crash(PLANE_T, PLANE_FOR_S, PLANE, start, (hit[0], hit[1], hit[2] + 1.0))
    for t, right, on in (
        (0.0, 0.0, 0.0), (0.0, 5.0, 2.0), (0.0, -5.0, -2.0), (0.75, 2.0, -6.0), (1.5, -7.0, 1.0),
        (2.75, 6.0, 5.0), (4.5, -3.0, 6.0), (7.0, 8.0, -1.0), (10.0, -6.0, -4.0), (14.0, 3.0, 4.0),
    ):  # fmt: skip
        zone.blast(hit_t + t, (hit[0] + right, hit[1] + on, hit[2] + 1.0))
    return route(name, "12:00", "CLEAR", 60.0, samples), zone


# ---- 6: the beach ----

LIFT_T = 24.0
BEACH_FROM_T = 23.5
BEACH_FLY_MPS = 16.0
BEACH_HIGH_M = 45.0


def kit_vice_walk():
    name = "kit-vice-walk"
    way, metres = street("beach-boulevard")
    first = metres(BEACH_FROM_T)
    times = steps(name)
    gone = travel(times, lambda t: 1.6 + (BEACH_FLY_MPS - 1.6) * ramp(t, LIFT_T, LIFT_T + 10.0))
    need(first + gone[-1] <= way.length, f"{name}: the street ends {first + gone[-1] - way.length:.0f} m too early")

    def camera(t):
        i = min(int(t / STEP_S), len(gone) - 2)
        return first + gone[i] + (gone[i + 1] - gone[i]) * (t / STEP_S - i)

    eyes, looks = [], []
    for t in times:
        s = camera(t)
        up = ramp(t, LIFT_T, LIFT_T + 20.0)
        x, y, z = way.beside(s, 2.8 * (1.0 - up))
        eyes.append((x, y, z + WALK_EYE_M + (BEACH_HIGH_M - WALK_EYE_M) * up))
        ahead = way.beside(min(way.length, s + 8.0 + 27.0 * up), 2.8 * (1.0 - up))
        looks.append((yaw_along(ahead[0] - x, ahead[1] - y), -2.0 - 14.0 * up))
    # The road's own height moves by centimetres from sample to sample: a walker does not feel that.
    heights = even([e[2] for e in eyes], 8)
    samples = samples_of(name, [(x, y, z) for (x, y, _), z in zip(eyes, heights)], looks, 1.0)

    behind = way.beside(first - 8.0, SIDE_M, 1.0)
    zone = Zone(name, {"x": r2(behind[0]), "y": r2(behind[1]), "z": r2(behind[2])}, 10.0, 2.5, 3.0)
    crowd = TOURISTS + RESIDENTS
    # Both sides of the first 90 m, then people ahead of the flight.
    for i in range(26):
        s = first + 5.0 + 3.4 * i
        right = SIDE_M if i % 2 else -4.2
        does = "stand" if i % 5 == 2 else "wander"
        zone.actor(0.0, does, crowd[(3 * i) % len(crowd)], way.beside(s, right), way.heading(s, back=i % 3 != 0))
    for i in range(14):
        t = 27.0 + 1.5 * (i // 2)
        s = camera(t) + 75.0
        zone.actor(t, "wander", crowd[(5 * i + 2) % len(crowd)], way.beside(s, 4.2 if i % 2 else -4.2), way.heading(s, back=i % 4 < 2))
    for i in range(10):
        s = first + 28.0 + 15.0 * i
        back = i % 2 == 0
        zone.drive(1.0 + 2.0 * i, CARS[i], DRIVERS[i % len(DRIVERS)], way.beside(s, -2.8 if back else 0.0), way.heading(s, back), 9.0)
    for i in range(6):
        t = 32.0 + 3.0 * i
        s = camera(t) + 110.0
        zone.drive(t, CARS[(i + 4) % len(CARS)], DRIVERS[i % len(DRIVERS)], way.beside(s, 1.6), way.heading(s), 12.0)
    return route(name, "17:45", "CLEAR", 58.0, samples, [(34.0, "20:45")]), zone


# ---- 7: the finale ----

FINALE_SEED = 20261229
RISE_T = 45.0


def kit_finale():
    name = "kit-finale"
    way, _ = street("waterfront-towers")
    first = 6.0
    times = steps(name)
    gone = travel(times, lambda t: 5.0 + 2.0 * ramp(t, RISE_T, RISE_T + 6.0))

    def camera(t):
        i = min(int(t / STEP_S), len(gone) - 2)
        return first + gone[i] + (gone[i + 1] - gone[i]) * (t / STEP_S - i)

    eyes, looks = [], []
    for t in times:
        s = camera(t)
        up = ramp(t, RISE_T, 58.0)
        x, y, z = way.at(s)
        ahead = way.at(s + 14.0)
        eyes.append((x, y, z + DRIVE_EYE_M + 37.0 * up))
        looks.append((yaw_along(ahead[0] - x, ahead[1] - y), -4.0 - 24.0 * up))
    heights = even([e[2] for e in eyes], 8)
    samples = samples_of(name, [(x, y, z) for (x, y, _), z in zip(eyes, heights)], looks, 1.0)

    zone = Zone(name, {"x": -552.0, "y": 735.0, "z": 2.75}, 10.0, 3.0, 3.0)
    # Six waves of four against four, each ahead of the camera when it comes.
    fronts = []
    for wave in range(6):
        t = 9.0 * wave
        middle = camera(t) + (34.0 if wave < 5 else 42.0)
        fronts.append((t, middle))
        gangs(zone, way, t, middle, 4, wave)
        for k, right in ((-15.0, 3.0), (15.0, -3.0)):
            s = middle + k
            model = (SUVS + SEDANS)[(wave * 2 + (k > 0.0)) % 8]
            zone.actor(t, "park", model, way.beside(s, right), way.heading(s) + (55.0 if k > 0.0 else -50.0))
    # Cars that ram the barricades from behind them.
    for i, wave in enumerate((1, 3)):
        t, middle = fronts[wave]
        s = middle + 15.0
        zone.crash(t + 3.0, 2.0, SEDANS[i], way.beside(s + 36.0, 0.0), way.beside(s, 0.0))
        zone.blast(t + 5.0, way.beside(s, 0.0, 0.8))
        zone.blast(t + 5.5, way.beside(s + 2.5, 1.5, 1.0))
    for i, t in enumerate((6.0, 15.0, 24.0, 33.0)):
        s = camera(t) + 95.0
        zone.drive(t, SUVS[i % len(SUVS)], GANG_B[i % 2], way.beside(s, -2.2), way.heading(s, back=True), 14.0)
    # One explosion every 1.5 s, ahead of the camera and never next to it.
    rng = random.Random(FINALE_SEED)
    t = 4.0
    while t <= 58.0:
        s = camera(t) + rng.uniform(22.0, 70.0)
        right = rng.choice((-1.0, 1.0)) * rng.uniform(4.0, 9.0)
        zone.blast(t, way.beside(s, right, 0.8))
        t += 1.5
    return route(name, "23:30", "THUNDERSTORM", 58.0, samples), zone


SCENES = (kit_flight, kit_weather, kit_club, kit_highway, kit_plane_crash, kit_vice_walk, kit_finale)


def build():
    texts, zones = {}, []
    for scene in SCENES:
        flown, zone = scene()
        texts[f"{flown['name']}.json"] = route_text(flown) if flown["clock_changes"] else no_changes(route_text(flown))
        zones.append(zone.written())
    track = {"schema": 1, "name": TRACK, "origin": ORIGIN, "zones": zones}
    texts[f"{TRACK}.json"] = track_text(track)
    return texts


def no_changes(text):
    """A list without entries, on one line."""
    return text.replace('"clock_changes": [\n\n  ],', '"clock_changes": [],')


# ---- the checks, on what the text says ----

FLIGHTS = {"kit-flight": (CITY_LINE, CITY_ROOFS_M), "kit-weather": (BEACH_LINE, BEACH_ROOFS_M)}
WALKS = {"kit-club": (0.0, 60.0), "kit-plane-crash": (0.0, 60.0), "kit-vice-walk": (0.0, LIFT_T)}
SCENE_KEYS = ["invincible", "no_wanted", "traffic", "weather_changes", "explosions", "actors"]
ACTOR_KEYS = ["t", "does", "model", "east_m", "north_m", "up_m", "heading_deg"]
MORE_KEYS = {"drive": ["driver", "speed_mps"], "crash": ["to", "for_s"]}
PEOPLE = ("stand", "wander", "dance", "gang_a", "gang_b")
CARS_DO = ("park", "drive", "crash")
OFFSET_KEYS = ["east_m", "north_m", "up_m"]


def number(v):
    return isinstance(v, float) and math.isfinite(v)


def check_route(name, text):
    file = f"{name}.json"
    check_text(file, text)
    f = json.loads(text)
    need(list(f) == ROUTE_KEYS, f"{file}: the keys are {list(f)}")
    need(f["schema"] == 1 and f["name"] == name and f["origin"] == ORIGIN, f"{file}: the head is wrong")
    need(is_time(f["time_of_day"]) and f["weather"] in WEATHERS, f"{file}: time of day or weather")
    need(number(f["fov_deg"]) and 1.0 <= f["fov_deg"] <= 170.0, f"{file}: fov_deg")
    samples, seconds = f["samples"], SECONDS[name]
    need(2 <= len(samples) <= MAX_SAMPLES and len(samples) == round(seconds / STEP_S) + 1, f"{file}: {len(samples)} samples")
    for i, s in enumerate(samples):
        need(list(s) == SAMPLE_KEYS and all(number(v) for v in s.values()), f"{file}: sample {i}")
        need(s["t"] == i * STEP_S, f"{file}: sample {i} is not at {i * STEP_S} s")
        need(-180.0 <= s["yaw"] < 180.0 and abs(s["pitch"]) <= MAX_PITCH_DEG, f"{file}: sample {i} looks where it can't")
    before = 0.0
    for i, c in enumerate(f["clock_changes"]):
        need(list(c) == ["t", "time_of_day"] and is_time(c["time_of_day"]), f"{file}: clock_changes[{i}]")
        need(before < c["t"] < seconds, f"{file}: clock_changes[{i}] t={c['t']}")
        before = c["t"]
    facts = {"speed": [], "climb": [], "turn": [], "tilt": [], "z": [s["z"] for s in samples]}
    for a, b in zip(samples, samples[1:]):
        facts["speed"].append(math.hypot(b["x"] - a["x"], b["y"] - a["y"]) / STEP_S)
        facts["climb"].append(abs(b["z"] - a["z"]) / STEP_S)
        facts["turn"].append(abs(wrap_deg(b["yaw"] - a["yaw"])) / STEP_S)
        facts["tilt"].append(abs(b["pitch"] - a["pitch"]) / STEP_S)
    need(max(facts["turn"]) <= MAX_YAW_RATE_DPS, f"{file}: it turns at {max(facts['turn']):.1f} degrees a second")
    need(max(facts["tilt"]) <= 25.0, f"{file}: it tilts at {max(facts['tilt']):.1f} degrees a second")
    if name in FLIGHTS:
        line, roofs = FLIGHTS[name]
        way = straight(line[0], line[1], 0.0)
        facts["clear"] = math.inf
        for i, s in enumerate(samples):
            along = way.length * i / (len(samples) - 1)
            for near in (along - ROOF_STEP_M, along, along + ROOF_STEP_M):
                roof = roofs[min(max(int(near // ROOF_STEP_M), 0), len(roofs) - 1)]
                facts["clear"] = min(facts["clear"], s["z"] - roof)
        need(facts["clear"] >= ROOF_CLEAR_M - 0.02, f"{file}: only {facts['clear']:.1f} m over a roof")
    if name in WALKS:
        a, b = (round(t / STEP_S) for t in WALKS[name])
        # A sample is rounded to 1 cm, which moves the speed between two samples by up to 0.12 m/s.
        pace = [math.hypot(q["x"] - p["x"], q["y"] - p["y"]) for p, q in zip(samples[a : b - 7], samples[a + 8 : b + 1])]
        need(WALK_MIN_MPS - 0.06 <= min(pace) and max(pace) <= WALK_MAX_MPS, f"{file}: walks at {min(pace):.2f} to {max(pace):.2f} m/s")
        facts["pace"] = pace
    return f, facts


def camera_at(samples, t):
    i = min(int(max(t, 0.0) / STEP_S), len(samples) - 2)
    f = max(t, 0.0) / STEP_S - i
    return tuple(samples[i][k] + (samples[i + 1][k] - samples[i][k]) * f for k in ("x", "y", "z"))


def known_models():
    out = {PLANE, CLUB_DJ}
    for group in (RESIDENTS, TOURISTS, CUBANS, NIGHTLIFE, PARTY, GANG_A, GANG_B, CARS):
        out |= set(group)
    return {f"0x{m:016x}" for m in out}


def crash_line(way, start, end):
    """How far the straight way of a pushed car is from the road: up or down, and to the side. The
    runner itself adds the metre from the ground to the middle of a car."""
    off_road = off_line = 0.0
    for i in range(21):
        p = tuple(a + (b - a) * i / 20.0 for a, b in zip(start, end))
        near = min((math.hypot(q[0] - p[0], q[1] - p[1]), q[2]) for q in way)
        off_line, off_road = max(off_line, near[0]), max(off_road, abs(p[2] - near[1]))
    return off_road, off_line


def meeting(d, c, f):
    """How far a driven car is from a crashing one at the part `f` of the crash, if it goes straight."""
    t = c["t"] + c["for_s"] * f
    if t < d["t"] - MADE_EARLY_S:
        return math.inf
    gone, h = max(0.0, t - d["t"]) * d["speed_mps"], math.radians(d["heading_deg"])
    x = c["east_m"] + (c["to"]["east_m"] - c["east_m"]) * f
    y = c["north_m"] + (c["to"]["north_m"] - c["north_m"]) * f
    return math.hypot(d["east_m"] - math.sin(h) * gone - x, d["north_m"] + math.cos(h) * gone - y)


def check_zone(z, seconds, samples, streets):
    name, place, scene = z["name"], z["place"], z["scene"]
    need(list(z) == ["name", "route", "place", "settle_s", "scene"] and z["route"] == f"{name}.json", f"{name}: the zone's keys")
    need(list(place) == ["x", "y", "z"] and all(number(v) for v in place.values()), f"{name}: place")
    need(0.0 <= z["settle_s"] <= 300.0, f"{name}: settle_s")
    need([k for k in SCENE_KEYS if k in scene] == list(scene), f"{name}: the scene's keys are {list(scene)}")
    need(scene["invincible"] is True and scene["no_wanted"] is True, f"{name}: the player is not safe")
    need(list(scene["traffic"]) == ["vehicles", "people"] and all(number(v) and 0.0 <= v <= MAX_DENSITY for v in scene["traffic"].values()), f"{name}: traffic")
    changes = scene.get("weather_changes", [])
    need(len(changes) <= MAX_WEATHER_CHANGES, f"{name}: too many weather changes")
    before = 0.0
    for i, c in enumerate(changes):
        need(list(c) == ["t", "weather"] and c["weather"] in WEATHERS and before < c["t"] < seconds, f"{name}: weather_changes[{i}]")
        before = c["t"]

    def world(o):
        return place["x"] + o["east_m"], place["y"] + o["north_m"], place["z"] + o["up_m"]

    facts = {"blasts": 0, "nearest_blast": math.inf, "farthest_actor": 0.0, "nearest_actor": math.inf, "off_road": 0.0, "off_line": 0.0}
    before = 0.0
    for i, b in enumerate(scene.get("explosions", [])):
        need(list(b) == ["t", *OFFSET_KEYS, "kind"] and b["kind"] == BLAST_KIND, f"{name}: explosions[{i}]")
        need(all(number(b[k]) and abs(b[k]) <= MAX_BLAST_OFFSET_M for k in OFFSET_KEYS), f"{name}: explosions[{i}] is too far from the place: {b}")
        need(before <= b["t"] <= seconds, f"{name}: explosions[{i}] t={b['t']}")
        before = b["t"]
        gap = math.dist(world(b), camera_at(samples, b["t"]))
        need(gap <= REACH_M, f"{name}: explosions[{i}] is {gap:.0f} m from the camera")
        facts["blasts"] += 1
        facts["nearest_blast"] = min(facts["nearest_blast"], gap)
    need(facts["blasts"] <= MAX_BLASTS, f"{name}: too many explosions")

    for p in samples:
        gap = math.hypot(p["x"] - place["x"], p["y"] - place["y"])
        need(gap >= 0.7 or p["z"] - place["z"] > 2.0, f"{name}: the camera goes through the player at {p['t']} s")

    models, counts, stood, before = known_models(), {}, [], 0.0
    for i, a in enumerate(scene.get("actors", [])):
        what = f"{name}: actors[{i}] ({a['does']})"
        need(a["does"] in PEOPLE + CARS_DO, f"{what}: does what?")
        need(list(a) == ACTOR_KEYS + MORE_KEYS.get(a["does"], []), f"{what}: the keys are {list(a)}")
        need(all(number(a[k]) and abs(a[k]) <= MAX_ACTOR_OFFSET_M for k in OFFSET_KEYS), f"{what}: too far from the place")
        need(number(a["heading_deg"]) and -180.0 <= a["heading_deg"] < 180.0, f"{what}: heading_deg")
        need(a["model"] in models and a.get("driver", a["model"]) in models, f"{what}: a model that is not in the list")
        need(before <= a["t"] <= seconds, f"{what}: t={a['t']} is out of order or outside the route")
        before = a["t"]
        counts[a["does"]] = counts.get(a["does"], 0) + 1
        at = world(a)
        # Made up to MADE_EARLY_S before its time, a crash exactly at it.
        early = 0.0 if a["does"] == "crash" else MADE_EARLY_S
        flown = a["does"] == "crash" and a["up_m"] - a["to"]["up_m"] > FLOWN_ABOVE_M
        for t in (a["t"] - early, a["t"]):
            gap = math.dist(at, camera_at(samples, t))
            need(flown or gap <= REACH_M, f"{what} at {a['t']} s is {gap:.0f} m from the camera")
            if not flown:
                facts["farthest_actor"] = max(facts["farthest_actor"], gap)
        if a["does"] == "drive":
            need(number(a["speed_mps"]) and 0.0 < a["speed_mps"] <= MAX_ACTOR_SPEED, f"{what}: speed_mps")
        if a["does"] == "crash":
            end = world(a["to"])
            need(list(a["to"]) == OFFSET_KEYS and all(number(v) and abs(v) <= MAX_ACTOR_OFFSET_M for v in a["to"].values()), f"{what}: to")
            need(number(a["for_s"]) and CRASH_MIN_S <= a["for_s"] <= CRASH_MAX_S and a["t"] + a["for_s"] <= seconds, f"{what}: for_s")
            hit = a["t"] + a["for_s"]
            need(any(b["t"] == hit and math.dist(world(b), end) < 6.0 for b in scene["explosions"]), f"{what}: no explosion where it ends")
            need(math.dist(end, camera_at(samples, hit)) <= REACH_M, f"{what}: ends out of sight")
            need(math.dist(end, camera_at(samples, hit)) >= 18.0, f"{what}: ends in the camera's face")
            need(math.dist(at, end) / a["for_s"] <= 120.0, f"{what}: faster than anything flies")
            if not flown:
                up, off = crash_line(streets[name], at, end)
                need(up <= MAX_OFF_ROAD_M and off <= 2.8 + MAX_OFF_LINE_M, f"{what} at {a['t']} s: {up:.2f} m off the road's height, {off:.2f} m off its line")
                facts["off_road"], facts["off_line"] = max(facts["off_road"], up), max(facts["off_line"], off)
        size = 2.4 if a["does"] in CARS_DO else 0.4
        for other, t, where in stood:
            gap = math.dist(at, where)
            need(gap >= size + other or a["does"] == "crash" or abs(a["t"] - t) >= 4.0 and a["does"] == "drive", f"{what} at {a['t']} s is {gap:.1f} m from another one of {t} s")
        if a["does"] not in ("drive", "crash"):
            stood.append((size, a["t"], at))
        if a["does"] in ("stand", "dance", "park", "gang_a", "gang_b"):
            # The camera may not go through someone who stands there.
            for p in samples:
                if p["t"] >= a["t"]:
                    over = p["z"] - at[2]
                    gap = math.hypot(p["x"] - at[0], p["y"] - at[1])
                    if -0.5 < over < 2.2:
                        facts["nearest_actor"] = min(facts["nearest_actor"], gap)
    actors = scene.get("actors", [])
    for d in (a for a in actors if a["does"] == "drive"):
        for c in (a for a in actors if a["does"] == "crash" and a["up_m"] - a["to"]["up_m"] <= FLOWN_ABOVE_M):
            gap = min(meeting(d, c, i / 20.0) for i in range(21))
            need(gap >= CRASH_FREE_M, f"{name}: the car of {d['t']} s is {gap:.1f} m from the crash of {c['t']} s")
    people = sum(n for d, n in counts.items() if d in PEOPLE)
    vehicles = sum(n for d, n in counts.items() if d in CARS_DO)
    need(people <= MAX_PEOPLE and vehicles <= MAX_VEHICLES, f"{name}: {people} people and {vehicles} vehicles")
    need(facts["nearest_actor"] >= 1.2, f"{name}: the camera passes {facts['nearest_actor']:.2f} m from someone who stands there")
    facts.update(counts=counts, people=people, vehicles=vehicles)
    return facts


def check_track(text, routes):
    check_text(f"{TRACK}.json", text)
    f = json.loads(text)
    need(list(f) == TRACK_KEYS and f["schema"] == 1 and f["name"] == TRACK and f["origin"] == ORIGIN, f"{TRACK}.json: the head is wrong")
    need([z["name"] for z in f["zones"]] == list(SECONDS), f"{TRACK}.json: the zones are not the seven in order")
    need(sum(routes[z["name"]]["samples"][-1]["t"] for z in f["zones"]) == ALL_SECONDS, f"{TRACK}.json: not {ALL_SECONDS} s in all")
    streets = {"kit-highway": street("river-motorway")[0], "kit-finale": street("waterfront-towers")[0]}
    roads = {k: [w.at(0.5 * i) for i in range(int(w.length / 0.5))] for k, w in streets.items()}
    return {z["name"]: check_zone(z, SECONDS[z["name"]], routes[z["name"]]["samples"], roads) for z in f["zones"]}


def main():
    texts = build()
    need(texts == build(), "the second build gave other files than the first")
    routes, flown = {}, {}
    for name in SECONDS:
        routes[name], flown[name] = check_route(name, texts[f"{name}.json"])
    zones = check_track(texts[f"{TRACK}.json"], routes)

    # The routes first: the track is only written when every route it names is beside it.
    for file, text in texts.items():
        (ROUTES / file).write_bytes(text.encode("ascii"))
    for file, text in texts.items():
        data = (ROUTES / file).read_bytes()
        need(data == text.encode("ascii"), f"{file}: the file on disk is not what was written")
        print(f"{hashlib.sha256(data).hexdigest()}  {len(data):>6} bytes  runner/routes/{file}")
    for name, f in flown.items():
        z = zones[name]
        did = ", ".join(f"{n} {d}" for d, n in z["counts"].items()) or "nobody"
        print(f"{name}: {SECONDS[name]:.0f} s, {sum(f['speed']) * STEP_S:.0f} m at {min(f['speed']):.1f} to {max(f['speed']):.1f} m/s")
        print(f"  height {min(f['z']):.1f} to {max(f['z']):.1f} m, climbs {max(f['climb']):.1f} m/s, turns {max(f['turn']):.1f} and tilts {max(f['tilt']):.1f} degrees a second at most")
        if "clear" in f:
            print(f"  at least {f['clear']:.1f} m over every roof within {ROOF_STEP_M:.0f} m")
        print(f"  {z['people']} people, {z['vehicles']} vehicles: {did}")
        if z["people"] + z["vehicles"]:
            print(f"  made at most {z['farthest_actor']:.0f} m from the camera")
        if z["blasts"]:
            print(f"  {z['blasts']} explosions, the nearest {z['nearest_blast']:.1f} m from the camera")
        if z["off_line"]:
            print(f"  crash cars stay {z['off_road']:.2f} m from the road's height and {z['off_line']:.2f} m from its line")


if __name__ == "__main__":
    try:
        main()
    except Broken as e:
        sys.exit(f"kit_routes: {e}")
