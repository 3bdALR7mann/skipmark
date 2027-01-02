"""Fast checks without video files or the text model. Run: python -m unittest discover -s tests"""
import argparse
import contextlib
import hashlib
import io
import os
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import zlib
from unittest import mock

import numpy as np

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "engine"))
import credits  # noqa: E402
import get_model  # noqa: E402
import intro  # noqa: E402
import plex_credits  # noqa: E402
import refine  # noqa: E402
import server  # noqa: E402
import shared  # noqa: E402
import skipmark  # noqa: E402
import slides  # noqa: E402
import titles  # noqa: E402

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import e2e_engine  # noqa: E402
import library_check  # noqa: E402


class Tape:
    """Readings for first_card(): story everywhere except where the test says otherwise."""

    def __init__(self, **spans):
        self.spans = spans

    def at(self, t):
        for a, b, reading in self.spans.values():
            if a <= t < b:
                return reading
        return (0, 0.9, 2.0)


CARD, BLACK, CUT = (150, 0.6, 1.0), (0, 0.0, 0.0), (0, 0.8, 30.0)


class Names(unittest.TestCase):
    def test_numbers(self):
        for path, want in {"/x/Show.S02E07.mkv": (2, 7), "/x/Show 3x04.mkv": (3, 4), "/x/Season 01/Ep09.mkv": (1, 9),
                           "/x/Season 02/ALIKHTIYAR E28-Rip[1080p].mkv": (2, 28), "/x/الموسم 3/الحلقة 5.mkv": (3, 5),
                           "/x/الموسم 3/الحلقه 5.mkv": (3, 5), "/x/مسلسل حلقه 12.mkv": (0, 12),
                           "/x/One.Piece.S01E1050.mkv": (1, 1050), "/x/One.Piece.S01E1051.mkv": (1, 1051),
                           "/x/One.Piece.E1050.mkv": (0, 1050), "/x/One.Piece.Ep.1050.mkv": (0, 1050),
                           "/x/Show E 12.mkv": (0, 12), "/x/Show 1x1050.mkv": (1, 1050),
                           "/x/Show.E05Part1.mkv": (0, 5),
                           "/x/WALL-E.2008.1080p.mkv": None, "/x/WALL-E (2008).mkv": None,
                           "/x/Show Final Episode 1080p.mkv": None, "/x/Show.Special.Episode.2023.mkv": None,
                           "/x/Show.Special.Episode.2023.Ep05.mkv": (0, 5),
                           "/x/Some Movie (2020) 1080p.mkv": None, "/x/The One2 Film.mkv": None}.items():
            self.assertEqual(skipmark.episode_key(path), want, path)

    def test_neighbours_stay_in_the_show_and_season(self):
        with tempfile.TemporaryDirectory() as d:
            for p in ("A/Season 01/Ep01.mkv", "A/Season 01/Ep02.mkv", "A/Season 01/Ep03.mkv", "A/Season 02/Ep01.mkv",
                      "B1/Ep01.mkv", "B2/Ep02.mkv", "B3/Ep03.mkv",
                      "C/x1/Good.S01E01.mkv", "C/x2/Good.S01E02.mkv", "C/x3/Good.S01E03.mkv", "C/x0/Other.S01E02.mkv"):
                os.makedirs(os.path.dirname(os.path.join(d, p)), exist_ok=True)
                open(os.path.join(d, p), "w").close()

            def near(p):
                return sorted(os.path.relpath(x, d).replace(os.sep, "/") for x in skipmark.neighbours(os.path.join(d, p)))
            self.assertEqual(near("A/Season 01/Ep01.mkv"), ["A/Season 01/Ep02.mkv", "A/Season 01/Ep03.mkv"])
            self.assertEqual(near("B1/Ep01.mkv"), [])
            self.assertEqual(near("C/x1/Good.S01E01.mkv"), ["C/x2/Good.S01E02.mkv", "C/x3/Good.S01E03.mkv"])

    def test_shows_with_alike_names_in_one_folder(self):
        def near(me, *names):
            with tempfile.TemporaryDirectory() as d:
                for name in (me, *names):
                    open(os.path.join(d, name), "w").close()
                return [os.path.basename(x) for x in skipmark.neighbours(os.path.join(d, me))]
        dark = [f"Dark.S01E0{n}.mkv" for n in (1, 2, 3)]
        matter = [f"Dark.Matter.S01E0{n}.mkv" for n in (1, 2, 3, 4)]
        self.assertEqual(near(*dark, *matter), dark[1:])
        self.assertEqual(near(*matter, *dark), matter[1:])
        self.assertEqual(near("Show.S01E01.mkv", "Show.1999.S01E02.mkv", "Show 1080p S01E03.mkv"), ["Show.1999.S01E02.mkv", "Show 1080p S01E03.mkv"])
        self.assertEqual(near("Show.2005.S01E01.mkv", "Show.S01E02.mkv", "Show.S01E03.mkv"), ["Show.S01E02.mkv", "Show.S01E03.mkv"])
        old = [f"Show.S01E0{n}.mkv" for n in (1, 2, 3)]                   # both seasons are there: two shows
        self.assertEqual(near(*old, *(f"Show.1999.S01E0{n}.mkv" for n in (2, 3, 4))), old[1:])
        self.assertEqual(near(*old[:2], *(f"Show.1999.S01E0{n}.mkv" for n in (1, 2, 3))), old[1:2])     # also when few are there
        self.assertEqual(near(*old, "Show.1999.S01E01.mkv", "Show.1999.S01E04.mkv"), old[1:])           # or only this number comes twice
        self.assertEqual(near("Show.1978.S01E01.mkv", "Show.2003.S01E02.mkv", "Show.2003.S01E03.mkv"), [])
        self.assertEqual(near("Space.1999.1975.S01E01.mkv", "Space.1999.2020.S01E02.mkv", "Space.1999.2020.S01E03.mkv"), [])
        mixed = ["Show.720p.S01E01.mkv", "Show.1080p.S01E02.mkv", "Show.4K.S01E03.mkv", "Show.1999.S01E04.mkv"]
        for me in mixed:                                                  # one season in several qualities
            self.assertEqual(sorted(near(me, *(m for m in mixed if m != me))), sorted(m for m in mixed if m != me))
        self.assertEqual(near("مسلسل ٢٠٢٠ الحلقة 1.mkv", "مسلسل الحلقة 2.mkv", "مسلسل الحلقة 3.mkv"), ["مسلسل الحلقة 2.mkv", "مسلسل الحلقة 3.mkv"])
        self.assertEqual(near("1923.S01E01.mkv", "1923.S01E02.mkv", "1923.S01E03.mkv", "1883.S01E04.mkv"), ["1923.S01E02.mkv", "1923.S01E03.mkv"])
        self.assertEqual(near("E01.mkv", "E02.mkv", "Show E03.mkv"), ["E02.mkv", "Show E03.mkv"])
        self.assertEqual(near("مسلسل الحلقة 1.mkv", "مسلسل الحلقة 2.mkv", "مسلسل آخر الحلقة 3.mkv", "مسلسل الحلقة 4.mkv"),
                         ["مسلسل الحلقة 2.mkv", "مسلسل الحلقة 4.mkv"])
        self.assertEqual(near("مسلسل الحلقه 1.mkv", "مسلسل الحلقة 2.mkv", "مسلسل حلقه 3.mkv"), ["مسلسل الحلقة 2.mkv", "مسلسل حلقه 3.mkv"])   # two spellings


class ShowsOfSeveralYears(unittest.TestCase):
    """"Show", "Show 1999" and "Show 2003" in one folder."""

    def near(self, me, *names):
        with tempfile.TemporaryDirectory() as d:
            for name in (me, *names):
                open(os.path.join(d, name), "w").close()
            return sorted(os.path.basename(x) for x in skipmark.neighbours(os.path.join(d, me)))

    def each(self, *groups):
        """Every episode is compared with its own group only."""
        names = [n for g in groups for n in g]
        for g in groups:
            for me in g:
                self.assertEqual(self.near(me, *(n for n in names if n != me)), sorted(n for n in g if n != me), me)

    def test_no_number_comes_twice(self):
        self.each([f"Show.S01E0{n}.mkv" for n in (1, 2, 3)], [f"Show.1999.S01E0{n}.mkv" for n in (4, 5, 6)], [f"Show.2003.S01E0{n}.mkv" for n in (7, 8, 9)])

    def test_one_episode_of_each(self):
        self.each(["Show.S01E01.mkv"], ["Show.1999.S01E02.mkv"], ["Show.2003.S01E03.mkv"])
        self.each(["Show.1999.S01E01.mkv"], ["Show.2003.S01E02.mkv"])
        self.each(["Show.S01E01.mkv"], ["Show.1999.S01E02.mkv"], ["Show.2003.S01E02.mkv"])      # the years share a number

    def test_arabic_names_and_qualities(self):
        self.each(["مسلسل الحلقة 1.mkv", "مسلسل 720p الحلقة 2.mkv"], ["مسلسل ١٩٩٩ الحلقة 3.mkv", "مسلسل 1999 1080p الحلقة 4.mkv"], ["مسلسل ٢٠٠٣ الحلقة 5.mkv"])

    def test_one_year_is_still_the_same_show(self):
        self.each(["Show.S01E01.mkv", "Show.1999.S01E02.mkv", "Show.S01E03.mkv", "Show.1999.1080p.S01E04.mkv"])
        self.each(["Show.S01E01.mkv", "Show.1999.S01E02.mkv", "Show.S01E03.mkv"], ["Show.2003.S02E01.mkv", "Show.2003.S02E02.mkv"])    # another season
        self.each(["Show.S01E01.mkv", "Show.1999.S01E02.mkv", "Show.S01E03.mkv"], ["Other.2003.S01E04.mkv", "Other.2003.S01E05.mkv"])

    def test_names_of_episodes_before_the_number(self):
        self.each(["The Pilot S01E01.mkv", "Going Home S01E02.mkv", "Summer 2003 S01E03.mkv"])


class LongAndShortNamesInOneSeason(unittest.TestCase):
    """One episode comes from another release and spells the show differently. Seen in a real library after 0.5.4."""

    def near(self, folder, me, *names):
        with tempfile.TemporaryDirectory() as top:
            d = os.path.join(top, folder)
            os.makedirs(d)
            for name in (me, *names):
                open(os.path.join(d, name), "w").close()
            return sorted(os.path.basename(x) for x in skipmark.neighbours(os.path.join(d, me)))

    def test_the_odd_one_is_compared_with_its_season(self):
        long = [f"Harbor.P.D.S05E0{n}.1080p.mkv" for n in (2, 3, 4)]
        for folder in ("Harbor (2004)/Season 05", "الموسم 5"):
            self.assertEqual(self.near(folder, "Harbor.S05E01.The.First.Tide.1080p.mkv", *long), long)
            self.assertEqual(len(self.near(folder, *long, "Harbor.S05E01.The.First.Tide.1080p.mkv")), 3)
        short = [f"Rangers.S01E0{n}.mkv" for n in (1, 2, 4)]
        self.assertEqual(self.near("Season 01", "Rangers.A.Canyon.Story.S01E03.mkv", *short), short)

    def test_two_shows_stay_apart(self):
        dark, matter = [f"Dark.S01E0{n}.mkv" for n in (1, 2, 3)], [f"Dark.Matter.S01E0{n}.mkv" for n in (3, 4, 5)]
        self.assertEqual(self.near("Season 01", *dark, *matter), dark[1:])            # number 3 comes twice
        self.assertEqual(self.near("Season 01", *matter, *dark), matter[1:])
        self.assertEqual(self.near("Downloads", *dark, "Dark.Matter.S01E04.mkv"), dark[1:])      # nothing says that this folder is one season
        self.assertEqual(self.near("Season 01", *dark, "Darkness.S01E04.mkv", "Other.S01E05.mkv"), dark[1:])
        self.assertEqual(self.near("Season 01", "Show.S01E01.mkv", "Show.A.S01E02.mkv", "Show.B.S01E02.mkv", "Show.A.S01E03.mkv"), [])
        self.assertEqual(self.near("Season 01", "Show.1999.S01E01.mkv", "Show.A.2003.S01E02.mkv", "Show.A.2003.S01E03.mkv"), [])
        for folder in ("Downloads 1", "Shows 2", "مسلسلات 1"):                                  # a number at the end is no season
            season = "S02" if "2" in folder else "S01"
            self.assertEqual(self.near(folder, f"Dark.{season}E01.mkv", f"Dark.Matter.{season}E02.mkv", f"Dark.Matter.{season}E03.mkv"), [], folder)
        for one, two in (("Show.A.1999", "Show.A.2003"), ("Show.A", "Show.B")):
            self.assertEqual(self.near("Season 01", "Show.S01E01.mkv", f"{one}.S01E02.mkv", f"{one}.S01E03.mkv", f"{two}.S01E04.mkv", f"{two}.S01E05.mkv"), [])


class EndToEndPreflight(unittest.TestCase):
    """The end-to-end tests stop before any container when the engine would not find the demo folder."""

    def setUp(self):
        patch = mock.patch.object(e2e_engine, "ENGINE", server.HOME)
        patch.start()
        self.addCleanup(patch.stop)

    def ask(self, media, source="/media", **state):
        maps = [server.mapping(f"{source}={media}")]
        with mock.patch.multiple(server.Handler, **{"maps": maps, "refine": True, "problem": None, "log_message": lambda *a: None, **state}), \
                mock.patch.object(server, "folders", lambda: []):
            engine = server.Server(("127.0.0.1", 0), server.Handler)
            threading.Thread(target=engine.serve_forever, daemon=True).start()
            try:
                e2e_engine.preflight(engine.server_address[1], media)
            finally:
                engine.shutdown()
                engine.server_close()

    def test_right_and_wrong_engines(self):
        with tempfile.TemporaryDirectory() as media, tempfile.TemporaryDirectory() as other:
            self.ask(media)
            with self.assertRaisesRegex(SystemExit, "Wrong --map"):       # what Git Bash makes of "/media=C:/demo"
                self.ask(media, "C:/Program Files/Git/media")
            with self.assertRaisesRegex(SystemExit, "Wrong --map"):
                self.ask(media, maps=[("/media", other)])
            with self.assertRaisesRegex(SystemExit, "without --refine"):
                self.ask(media, refine=False)
            with mock.patch.object(server, "HOME", other), self.assertRaisesRegex(SystemExit, "not the one in"):
                self.ask(media)

    def test_no_test_counts_on_an_engine_that_is_already_there(self):
        for name in ("emby_e2e.py", "jf_e2e.py"):
            with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), name), encoding="utf-8") as f:
                code = f.read()
            self.assertIn("e2e_engine.start(MEDIA)", code, name)
            self.assertNotIn("8765", code, name)
            self.assertLess(code.index("e2e_engine.start(MEDIA)"), code.index('docker("rm"'), name)


class LibraryGate(unittest.TestCase):
    """No release without a run of this very engine on real episodes."""

    def test_a_module_that_was_not_committed_stops_the_tag(self):
        hook = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "hooks", "pre-push")
        with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as d:
            def git(*args, **k):
                return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.com", *args], cwd=d, capture_output=True, text=True, **k)
            if git("init").returncode:
                self.skipTest("no git")
            os.makedirs(os.path.join(d, "rust")), os.makedirs(os.path.join(d, "tests")), os.makedirs(os.path.join(d, "hooks"))
            for name, text in (("rust/a.rs", ""), ("tests/library_check.py", "print('asked')")):
                with open(os.path.join(d, name), "w") as f:
                    f.write(text)
            with open(hook, "rb") as f, open(os.path.join(d, "hooks", "pre-push"), "wb") as g:
                g.write(f.read().replace(b"\r\n", b"\n"))
            os.chmod(os.path.join(d, "hooks", "pre-push"), 0o755)
            git("add", "."), git("commit", "-m", "x"), git("init", "--bare", "there.git"), git("tag", "v1")
            git("config", "core.hooksPath", "hooks")
            open(os.path.join(d, "rust", "b.rs"), "w").close()
            self.assertIn("not the one in this folder", git("push", os.path.join(d, "there.git"), "v1").stderr)
            os.remove(os.path.join(d, "rust", "b.rs"))
            self.assertIn("asked", git("push", os.path.join(d, "there.git"), "v1").stderr)

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        engine = os.path.join(self.dir.name, "engine")
        os.makedirs(engine)
        open(os.path.join(engine, "skipmark-server.exe"), "w").close()
        patches = [mock.patch.object(library_check, name, os.path.join(self.dir.name, name)) for name in ("SET", "TIMES", "LIBRARY")]
        patches += [mock.patch.object(e2e_engine, "ENGINE", engine),
                    mock.patch.object(library_check, "near", lambda files: [len(skipmark.neighbours(f)) for f in files])]
        for patch in patches:
            patch.start()
            self.addCleanup(patch.stop)

    def measured(self, engine=None, **last):
        rows = [{"file": f"{n}.mkv", "off": {"credits": 0.0}} for n in range(library_check.ENOUGH)]
        library_check.save(library_check.TIMES, {"engine": engine or library_check.engine_id(), "rows": rows[1:] + [{"file": "x.mkv", "off": {}, **last}]})
        with contextlib.redirect_stdout(io.StringIO()):
            return library_check.measured()

    def test_times(self):
        self.assertIn("never tried", library_check.measured()[0])
        self.assertEqual(self.measured(off={"credits": 0.9}), [])
        self.assertIn("never tried", self.measured(engine="another")[0])
        self.assertIn("+1.50 s off", self.measured(off={"credits": 1.5})[0])
        self.assertIn("not found", self.measured(off={"intro_start": None})[0])
        self.assertIn("could not be read", self.measured(error="damaged")[0])
        library_check.save(library_check.TIMES, {"engine": library_check.engine_id(), "rows": [{"file": "x.mkv", "off": {}}]})
        self.assertIn("are needed", library_check.measured()[0])

    def test_names(self):
        season = os.path.join(self.dir.name, "shows", "Harbor", "Season 05")
        os.makedirs(season)
        for name in ("Harbor.S05E01.mkv", *(f"Harbor.P.D.S05E0{n}.mkv" for n in (2, 3, 4))):
            open(os.path.join(season, name), "w").close()
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertIn("no library yet", library_check.names()[0])
            self.assertEqual(library_check.names([os.path.dirname(season)]), [])
            with mock.patch.object(skipmark, "longer_names", lambda *a: {}):       # as in 0.5.4
                self.assertEqual([os.path.basename(b) for b in library_check.names()], ["Harbor.S05E01.mkv"])
                self.assertEqual(library_check.names(accept=True), [])
                self.assertEqual(library_check.names(), [])
            self.assertIn("is not there", library_check.names([os.path.join(self.dir.name, "gone")])[0])


class FirstCard(unittest.TestCase):
    def test_early_answer_moves_to_the_card(self):
        self.assertEqual(credits.first_card(Tape(card=(1015, 1100, CARD)), 1000), 1015)

    def test_goes_back_over_a_gap_between_cards(self):
        self.assertEqual(credits.first_card(Tape(one=(970, 985, CARD), two=(993, 1100, CARD)), 1000), 970)

    def test_sign_before_a_black_gap_is_story(self):
        self.assertEqual(credits.first_card(Tape(sign=(980, 984, CARD), black=(996, 1000, BLACK), roll=(1000, 1100, CARD)), 1000), 996)

    def test_shop_sign_with_cuts_after_it_is_story(self):
        tape = Tape(sign=(988, 992, CARD), a=(993, 994, CUT), b=(995, 996, CUT), c=(997, 998, CUT), roll=(1000, 1100, CARD))
        self.assertEqual(credits.first_card(tape, 1000), 997)        # the cut that opens the credits background

    def test_names_over_a_montage_are_one_sequence(self):
        faint = (15, 0.86, 30.0)
        self.assertEqual(credits.first_card(Tape(title=(990, 993, CARD), montage=(993, 1000, faint), names=(1000, 1100, CARD)), 1000), 990)

    def test_cut_to_a_plain_card_is_the_start(self):
        tape = Tape(scene=(998, 999, CUT), card=(1002, 1100, (90, 0.06, 34.0)))
        self.assertEqual(credits.first_card(tape, 1001), 1002)

    def test_last_story_cut_before_a_black_title_is_not_taken(self):
        tape = Tape(cut=(1000, 1001, (0, 0.57, 27.0)), black=(1003, 1004, (0, 0.0, 14.8)), title=(1004, 1100, (125, 0.02, 2.0)))
        self.assertEqual(credits.first_card(tape, 1004), 1003)

    def test_map_in_a_scene_gives_way_to_the_closing_music(self):
        tape = Tape(map=(1000, 1006, CARD), a=(1008, 1009, CUT), b=(1014, 1015, CUT), c=(1021, 1022, CUT), roll=(1030, 1200, CARD))
        self.assertEqual(credits.follow_music(tape, 1000, [(1031, 1200, 1.0)]), 1030)
        self.assertEqual(credits.follow_music(tape, 1000, []), 1000)
        one = Tape(title=(1000, 1006, CARD), a=(1008, 1009, CUT), roll=(1030, 1200, CARD))      # a title, one cut, then the roll
        self.assertEqual(credits.follow_music(one, 1000, [(1031, 1200, 1.0)]), 1000)
        self.assertEqual(credits.follow_music(tape, 1000, [(1010, 1200, 1.0)]), 1000)

    def test_map_shown_until_the_credits_gives_way_to_the_closing_music(self):
        tape = Tape(map=(1000, 1006, CARD), a=(1007, 1008, CUT), b=(1010, 1011, CUT), again=(1016, 1024, CARD), c=(1024, 1025, CUT),
                    first=(1026, 1027, (150, 0.6, 40.0)), roll=(1027, 1200, CARD))
        self.assertEqual(credits.follow_music(tape, 1000, [(1028, 1200, 1.0)]), 1026)

    def test_cast_cards_before_the_shared_picture_are_credits(self):
        roll = Tape(cast=(1000, 1036, (150, 0.1, 5.0)), shared=(1036, 1100, CARD))
        self.assertTrue(credits.only_cards(roll, 1000, 1036))
        self.assertFalse(credits.only_cards(Tape(sign=(1000, 1004, CARD), roll=(1010, 1100, CARD)), 1000, 1010))
        self.assertFalse(credits.only_cards(roll, 1000, 1000.8))        # nothing in between says nothing

    def test_flicker_is_not_a_card(self):
        self.assertEqual(credits.first_card(Tape(flicker=(1005, 1006, CARD), card=(1020, 1100, CARD)), 1000), 1020)

    def test_no_card_keeps_the_first_answer(self):
        self.assertEqual(credits.first_card(Tape(), 1000), 1000)


class LastShot(unittest.TestCase):
    """The last shot of the story must not be taken for the first card."""

    def test_a_sign_right_before_the_black_gap_is_story(self):
        black, roll, sign = (1000, 1003, (0, 0.0, 0.0)), (1003, 1100, (150, 0.02, 1.0)), (38, 0.6, 1.0)
        self.assertEqual(credits.first_card(Tape(sign=(995, 1000, sign), black=black, roll=roll), 1001), 1000.0)
        self.assertEqual(credits.first_card(Tape(names=(960, 1000, sign), black=black, roll=roll), 1001), 960.0)      # names over the last scene

    def test_faint_text_before_a_cut_is_story(self):
        card = (1000, 1100, (150, 0.9, 30.0))
        self.assertEqual(credits.first_card(Tape(faint=(998, 1000, (10, 0.86, 2.0)), card=card), 1000), 1000.0)
        self.assertEqual(credits.first_card(Tape(faint=(998, 1000, (10, 0.3, 2.0)), card=card), 1000), 998.0)         # a name fading in on a plain card

    def test_text_of_the_last_scene_before_a_cut_to_the_card_is_story(self):
        text, cut, roll = (40, 0.8, 5.0), (1001, 1002, (0, 0.36, 63.0)), (1002, 1100, (90, 0.3, 3.0))
        for start in (1002, 993):                              # the first detector was right, or it started on that text
            self.assertEqual(credits.first_card(Tape(camera=(995, 1001, text), cut=cut, roll=roll), start), 1001.0, start)
        self.assertEqual(credits.first_card(Tape(names=(960, 1001, text), cut=cut, roll=roll), 1002), 960.0)          # names over the last scene
        cuts = {"cut%d" % t: (t, t + 1, (0, 0.8, 40.0)) for t in (986, 989, 992)}                                     # the same screen, seen before
        self.assertEqual(credits.first_card(Tape(before=(980, 986, text), camera=(995, 1001, text), cut=cut, roll=roll, **cuts), 993), 1001.0)

    def test_signs_in_quick_shots_that_end_just_before_the_card_are_story(self):
        tape = Tape(signs=(994, 997, (40, 0.85, 30.0)), last=(997, 998, (18, 0.84, 35.0)), cut=(998, 999, (0, 0.12, 40.0)), roll=(999, 1100, (398, 0.09, 0.0)))
        self.assertEqual(credits.first_card(tape, 999), 998.0)

    def test_names_over_drawings_begin_at_the_black_gap(self):
        tape = Tape(black=(996, 998, (0, 0.22, 0.5)), faint=(998, 1000, (20, 0.6, 25.0)), names=(1000, 1100, (34, 0.74, 23.0)))
        self.assertEqual(credits.first_card(tape, 1000), 996.0)

    def test_names_all_the_way_to_the_music_are_credits(self):
        cuts = {"cut%d" % t: (t, t + 1, CUT) for t in (1008, 1014, 1021)}
        self.assertEqual(credits.follow_music(Tape(**cuts, names=(1000, 1200, (40, 0.8, 5.0))), 1000, [(1031, 1200, 1.0)]), 1000)

    def test_guest_names_before_the_shared_cards(self):
        cards = Tape(black=(990, 994, BLACK), guests=(994, 1000, (132, 0.02, 0.5)), rest=(1000, 1100, (540, 0.08, 3.0)))
        self.assertEqual(credits.names_before(cards, 1000.5), 990.0)
        self.assertEqual(credits.names_before(Tape(rest=(1000, 1100, (540, 0.08, 3.0))), 1000.5), 1000.5)

    def test_black_with_a_raised_level_belongs_to_the_credits(self):
        roll = (1003, 1100, (40, 0.22, 1.0))
        self.assertEqual(credits.first_card(Tape(black=(980, 1003, (0, 0.16, 0.0)), roll=roll), 1004), 1003.0 - credits.BRIDGE)
        self.assertEqual(credits.first_card(Tape(night=(980, 1003, (0, 0.37, 0.0)), roll=roll), 1004), 1000.0)        # a still shot in the dark

    def test_a_shot_in_the_dark_is_not_the_black_gap(self):
        def dark(level, n):
            return np.full((n, 36, 64), level, np.uint8)
        self.assertEqual(shared.black_before(dark(17, 10), after=dark(7, 5)), 0)
        self.assertEqual(shared.black_before(np.concatenate([dark(17, 10), dark(7, 5)])), 5)
        self.assertEqual(shared.black_before(dark(17, 10), after=dark(120, 5)), 10)


class DarkScene(unittest.TestCase):
    def find(self, *parts):
        """parts: (background level, seconds). Every frame carries some lettering. The card is known to last until second 4."""
        def frames(path, start, length, fps, w, h, **k):
            film = [level for level, seconds in parts for _ in range(int(seconds * fps))]
            for level in film[int(start * fps):int((start + length) * fps)]:
                f = np.full((h, w), level, np.uint8)
                f[40:44, 40:80] = 200
                yield f
        with mock.patch.object(refine.media, "frames", frames):
            return refine.dark_scene("x.mkv", 4.0, 8.0)

    def test_a_scene_in_the_dark_after_a_card(self):
        self.assertAlmostEqual(self.find((3, 4), (10, 6)), 4.0, delta=0.1)

    def test_cards_on_black_are_no_scene(self):
        self.assertIsNone(self.find((3, 10)))
        self.assertIsNone(self.find((0, 4), (3, 6)))                    # two kinds of black
        self.assertIsNone(self.find((3, 4), (10, 0.5), (3, 6)))         # a flash
        self.assertIsNone(self.find((30, 4), (40, 6)))                  # the card is not on black


class SharedCard(unittest.TestCase):
    """The name of the episode or a quotation on black, right after the titles."""

    def read(self, mine, near, before="scene", early=0.0, at=100.0):
        """at: where the titles seem to end. mine, near: (what, seconds) from the end of the titles on. what: "black", "scene", or a number for a card.
        before: what the neighbours show until then. early: seconds by which it all comes sooner there."""
        def frames(path, start, length, fps, w, h, **k):
            film = [what for what, seconds in [(before, 65 - (0 if path == "x.mkv" else early))] + (mine if path == "x.mkv" else near) for _ in range(int(seconds * fps))]
            first = int(round((start - 35) * fps))
            for what in film[first:first + int(length * fps)]:
                f = np.full((h, w), 120 if what == "scene" else 0, np.uint8)
                for n in what if isinstance(what, tuple) else [what] if isinstance(what, int) else []:
                    f[40:46, 10 + 30 * n:35 + 30 * n] = 220
                yield f
        with mock.patch.object(refine.media, "frames", frames):
            got = refine.shared_card("x.mkv", at, [("a.mkv", 0.0), ("b.mkv", 0.0), ("c.mkv", 0.0)])
        self.begins = got and got[0]
        self.title = bool(got and got[2])
        return got and got[1]

    def test_a_quotation_is_read_out_at_its_own_length(self):
        near = [("black", 0.5), (2, 7), ("scene", 40)]
        self.assertAlmostEqual(self.read([("black", 0.5), (1, 16), ("black", 0.5), ("scene", 40)], near), 117.0, delta=0.3)

        self.assertEqual(self.begins, 100.0)

    def test_an_end_inside_the_card_goes_back_to_its_first_letter(self):
        film = [("black", 0.5), (1, 8), ("black", 0.5), ("scene", 40)]
        self.assertAlmostEqual(self.read(film, film, at=101.2), 109.0, delta=0.3)
        self.assertAlmostEqual(self.begins, 100.5, delta=0.1)
        self.assertAlmostEqual(self.read(film, film, at=105.0), 109.0, delta=0.3)      # far inside, and it stands still
        self.assertAlmostEqual(self.begins, 100.5, delta=0.3)

    def test_the_last_title_of_the_opening_is_no_card_after_it(self):
        film = [("black", 0.5), (1, 5), ("black", 0.5), ("scene", 40)]                  # the same words in every episode
        self.read(film, film, at=105.3)
        self.assertTrue(self.title)
        self.read(film, [("black", 0.5), (2, 5), ("black", 0.5), ("scene", 40)], at=105.3)
        self.assertFalse(self.title)
        film = [("black", 0.5), (1, 4), (2, 4), ("black", 0.5), ("scene", 40)]          # one title after the other
        self.read(film, film, at=104.8)
        self.assertGreaterEqual(self.begins or 104.8, 104.2)                             # not back to the first one

    def test_a_title_that_builds_up_letter_by_letter(self):
        mine = [(1, 1.5), ((1, 2), 1), ((0, 1, 2), 3), ("black", 1), ("scene", 40)]
        self.assertAlmostEqual(self.read(mine, [("black", 0.5), (2, 7), ("scene", 40)]), 106.5, delta=0.3)

    def test_the_card_comes_a_little_later_in_the_neighbours(self):
        near = [("black", 2), (2, 5), ("scene", 40)]
        self.assertAlmostEqual(self.read([(1, 3), ("black", 2), ("scene", 40)], near), 105.0, delta=0.3)

    def test_what_is_no_shared_card_stays(self):
        near = [("black", 0.5), (2, 7), ("scene", 40)]
        self.assertIsNone(self.read([("black", 0.5), (1, 6), ("scene", 40)], [("scene", 60)]))         # only this episode has it
        self.assertIsNone(self.read([("scene", 60)], near))
        self.assertIsNone(self.read([("black", 0.5), (1, 60)], near))                                  # it never goes
        self.assertAlmostEqual(self.read([(1, 4), (3, 4), ("scene", 40)], near), 104.0, delta=0.3)     # a date after the name

    def test_the_card_comes_a_little_sooner_in_the_neighbours(self):
        mine = [("black", 0.25), (1, 4), ("scene", 40)]
        for early in (0.0, 0.25, 0.5):
            self.assertAlmostEqual(self.read(mine, [("black", 0.25), (2, 4), ("scene", 40)], early=early), 104.25, delta=0.3)

    def test_a_longer_name_in_the_neighbours_does_not_confirm_a_date(self):
        self.assertIsNone(self.read([("black", 0.5), (1, 5), ("black", 1), ("scene", 40)], [(2, 3), ("scene", 40)], before=2))


class BehindTheScenes(unittest.TestCase):
    """200 seconds before the names: a calm story with bars, then quick pictures of the crew."""

    def begin(self, crew_bars=False, quick=True):
        def grab(path, start, length, rate):
            out = []
            for k in range(int(round(length * rate))):
                t = start + k / rate + 1e-6
                shot = ("crew", int((t - 150) / 0.8)) if t >= 150 and quick else ("last", int((t - 100) / 2.5)) if t >= 145 else ("story", int(t / 10))
                f = np.random.default_rng(zlib.crc32(repr(shot).encode())).integers(40, 220, (36, 64)).astype(np.uint8)
                if shot[0] != "crew" or crew_bars:
                    f[:4] = f[-4:] = 0
                out.append(f)
            return np.stack(out)
        with mock.patch.object(slides, "grab", grab):
            return slides.behind_the_scenes("x.mkv", 220.0)

    def test_the_last_shots_of_the_story_are_kept(self):
        self.assertAlmostEqual(self.begin(), 150.0, delta=0.2)         # the quick cuts touch two shots of the last scene

    def test_a_fast_scene_is_story(self):
        self.assertIsNone(self.begin(crew_bars=True))
        self.assertIsNone(self.begin(quick=False))


class ShortTitle(unittest.TestCase):
    """The name of the series on black, at another time in every episode."""

    def clip(self, *parts):
        """parts: (what, seconds). what: "black" or a number for lettering."""
        out = []
        for what, seconds in parts:
            f = np.zeros((36, 64), np.uint8)
            if what != "black":
                f[14:20, 6 + 12 * what:20 + 12 * what] = 220
            out += [f] * int(seconds * shared.FPS)
        return np.stack(out)

    def test_dark_places(self):
        at = np.arange(0, 200, 2.0)
        pictures = np.full((100, 36, 64), 120, np.uint8)
        pictures[3:6] = 0                               # logos of the studio
        pictures[50:60] = 0
        pictures[80] = 0                                # a short black
        self.assertEqual(titles.dark_places(at, pictures), [(98.0, 120.0)])
        self.assertEqual(titles.dark_places(np.zeros(0), np.zeros((0, 36, 64), np.uint8)), [])

    def test_lettering_the_neighbour_has_too(self):
        self.assertTrue(titles.lettering_on_black(self.clip(("black", 3), (1, 4), ("black", 5))))
        self.assertFalse(titles.lettering_on_black(self.clip(("black", 12))))
        self.assertFalse(titles.lettering_on_black(np.random.default_rng(1).integers(0, 60, (60, 36, 64)).astype(np.uint8)))     # a dark scene
        mine = self.clip(("black", 3), (1, 4), ("black", 5))
        self.assertEqual(list(titles.same_lettering(mine, self.clip(("black", 1), (1, 4), ("black", 6)))), list(range(15, 35)))
        self.assertIsNone(titles.same_lettering(mine, self.clip(("black", 1), (3, 4), ("black", 6))))      # a date of its own
        self.assertIsNone(titles.same_lettering(mine, self.clip(("black", 12))))                           # black alone proves nothing

    def test_a_night_scene_before_or_after_the_title_is_story(self):
        fine = titles.FINE

        def film(*parts):
            out = []
            for what, seconds in parts:
                for k in range(int(seconds * fine)):
                    f = np.full((90, 160), 120 if what == "day" else 2, np.uint8)
                    if what == "night":                    # a few lights that move
                        f[30:33, (5 * k) % 150:(5 * k) % 150 + 6] = 90
                    elif what in ("logo", "name"):
                        f[40:50, 30:60 if what == "logo" else 45] = 200
                    out.append(f)
            return out

        def edges(*parts, at):
            a, b = titles.edges_of(film(*parts), int(at[0] * fine), int(at[1] * fine) - 1)
            return a / fine, b / fine
        whole = (("day", 3), ("night", 4), ("black", 1), ("logo", 5), ("black", 1), ("name", 3), ("black", 1), ("day", 5))
        self.assertEqual(edges(*whole, at=(8, 13)), (7.0, 18.0))
        night = (("day", 3), ("black", 1), ("logo", 5), ("black", 1), ("night", 4), ("black", 1), ("day", 5))
        self.assertEqual(edges(*night, at=(4, 9)), (3.0, 10.0))
        self.assertIsNone(titles.edges_of(film(("day", 8), ("logo", 8), ("day", 10)), 8 * fine, 16 * fine - 1))     # no black: unknown edges

    def test_the_neighbours_must_mean_the_same_lettering(self):
        r = np.arange
        self.assertEqual(titles.together([[r(0, 15)], [r(30, 45)]]), [])
        self.assertEqual(titles.together([[r(0, 15), r(30, 45)], [r(30, 45)], [r(30, 45)], []])[0], (3, 30.0, 44.0))
        cards = [r(k, k + 15) for k in (0, 15, 30, 45)]
        self.assertEqual(titles.together([[np.concatenate(cards[::2])], [np.concatenate(cards[1::2])]]), [])       # taking turns
        self.assertEqual(titles.together([[r(0, 60)], [r(0, 15)]]), [(2, 0.0, 14.0)])                               # one goes on alone
        self.assertEqual(titles.together([]), [])
        self.assertFalse(titles.lettering_on_black(np.zeros((0, 36, 64), np.uint8)))

    def film(self, *parts, level=2, spot=False):
        out = []
        for what, seconds in parts:
            for k in range(int(seconds * titles.FINE)):
                f = np.full((90, 160), 120 if what == "day" else level, np.uint8)
                if what == "logo":
                    f[40:50, 30:60] = 200
                elif what == "walker":                     # a dim light that moves on a nearly even background
                    f[30:40, (3 * k) % 140:(3 * k) % 140 + 10] = 60
                elif what == "figure":                     # somebody dark walks by
                    f[30:42, (2 * k) % 140:(2 * k) % 140 + 6] = 0
                elif what == "typed":                      # the name of the episode, letter by letter
                    f[60:66, 20:24 + min(80, 2 * k)] = 200
                elif what == "slides in":                  # it comes in from the side within a second and then stands
                    at = 20 + max(0, 60 - 5 * k)
                    f[60:66, at:at + 40] = 200
                elif what == "quick":                      # the same within half a second
                    at = 20 + max(0, 60 - 10 * k)
                    f[60:66, at:at + 40] = 200
                elif what == "lights then a date":
                    if k < 3 * titles.FINE:
                        f[30:34, (3 * k) % 140:(3 * k) % 140 + 8] = 90
                    else:
                        f[60:66, 40:90] = 200
                elif what == "door":                       # a dark edge that grows from the side
                    f[:, :4 + k] = 0
                elif what == "slow":                       # the same within two seconds
                    at = 20 + max(0, 72 - 3 * k)
                    f[60:66, at:at + 40] = 200
                elif what == "window":                     # a lit window, and somebody dark walks by
                    f[10:16, 120:130] = 90
                    f[40:60, (2 * k) % 100:(2 * k) % 100 + 6] = 0
                if spot and what != "day":
                    f[5, 5] = 36
                out.append(f)
        return out

    def test_noise_in_the_black_and_a_dim_scene_after_the_title(self):
        fine, parts = titles.FINE, (("day", 3), ("black", 1), ("logo", 12), ("black", 1), ("day", 5))
        for more in ({}, {"level": 16}, {"level": 16, "spot": True}):
            self.assertEqual(titles.edges_of(self.film(*parts, **more), 4 * fine, 16 * fine - 1), (3 * fine, 17 * fine), more)
        for what in ("walker", "figure", "window"):
            scene = (("day", 3), ("black", 1), ("logo", 12), (what, 3), ("black", 1), ("day", 5))
            self.assertIsNone(titles.edges_of(self.film(*scene, level=16), 4 * fine, 16 * fine - 1), what)
        for what in ("typed", "slides in"):
            name = (("day", 3), ("black", 1), ("logo", 4), (what, 8), ("black", 1), ("day", 5))
            self.assertEqual(titles.edges_of(self.film(*name), 4 * fine, 8 * fine - 1), (3 * fine, 17 * fine), what)
        name = (("day", 3), ("black", 1), ("logo", 4), ("slow", 6), ("black", 1), ("day", 5))
        self.assertIsNone(titles.edges_of(self.film(*name), 4 * fine, 8 * fine - 1))       # known limit: no marker for a slow entrance
        scene = (("day", 3), ("black", 1), ("logo", 4), ("lights then a date", 7), ("black", 1), ("day", 5))
        self.assertIsNone(titles.edges_of(self.film(*scene), 4 * fine, 8 * fine - 1))
        scene = (("day", 3), ("black", 1), ("logo", 12), ("black", 1), ("door", 3), ("day", 5))
        found = titles.edges_of(self.film(*scene, level=16), 4 * fine, 16 * fine - 1)
        self.assertTrue(found is None or found[1] <= 17.5 * fine, found)                    # a door that closes is story
        scene = (("day", 3), ("black", 1), ("logo", 4), ("quick", 7), ("walker", 2), ("black", 1), ("day", 5))
        self.assertIsNone(titles.edges_of(self.film(*scene), 4 * fine, 8 * fine - 1))      # a light that moves after the name
        name = (("day", 3), ("black", 1), ("logo", 8), ("quick", 2.5), ("black", 1), ("day", 5))
        self.assertEqual(titles.edges_of(self.film(*name), 4 * fine, 12 * fine - 1), (3 * fine, int(15.5 * fine)))

    def test_a_date_after_the_title_is_story(self):
        fine = titles.FINE
        near = (("day", 3), ("black", 1), ("logo", 12), ("black", 1), ("typed", 4), ("black", 1), ("day", 5))
        touch = (("day", 3), ("black", 1), ("logo", 12), ("typed", 4), ("black", 1), ("day", 5))
        self.assertEqual(titles.edges_of(self.film(*near), 4 * fine, 16 * fine - 1, cards=False), (3 * fine, 17 * fine))
        self.assertIsNone(titles.edges_of(self.film(*touch), 4 * fine, 16 * fine - 1, cards=False))
        title = [(100.0, self.clip(("black", 3), (1, 4), ("black", 9)))]
        for theirs, want in ((None, False), (1.5, True), (9.0, False)):       # the neighbours: no card, one there too, one much later
            asked = []
            with mock.patch.multiple(titles, clips=lambda p: title, fade_in=lambda p, t: t, next_card=lambda p, t: 1.0 if p == "x" else theirs,
                                     plain_around=lambda p, a, b, cards: asked.append(cards)):
                titles.find_title("x", ["a", "b"])
            self.assertEqual(asked, [want])

    def test_a_name_that_fades_in_after_the_title(self):
        fine, rnd = titles.FINE, np.random.default_rng(4)
        film = self.film(("day", 3), ("black", 1), ("logo", 5), ("black", 2))
        for k in range(4 * fine):                          # noise, and lettering that needs a second to come up
            f = rnd.integers(0, 5, (90, 160)).astype(np.uint8)
            f[60:66, 40:90] = 4 + min(fine, k + 1) * 196 // fine
            film.append(f)
        film += self.film(("black", 1), ("day", 5))
        self.assertEqual(titles.edges_of(film, 4 * fine, 9 * fine - 1), (3 * fine, 16 * fine))
        self.assertEqual(titles.edges_of(film, 4 * fine, 9 * fine - 1, cards=False)[0], 3 * fine)
        self.assertLessEqual(titles.edges_of(film, 4 * fine, 9 * fine - 1, cards=False)[1], 11.5 * fine)      # it may be a date

    def test_other_lettering_after_the_shared_one(self):
        def after(*parts):
            film = self.film(("logo", 1), *parts)
            with mock.patch.object(titles.media, "frames", lambda p, t, n, fps, w, h, **k: iter(film[::titles.FINE // fps])):
                return titles.next_card("x.mkv", 100.0)
        self.assertAlmostEqual(after(("black", 1), ("typed", 4), ("day", 3)), 2.0, delta=0.3)
        self.assertIsNone(after(("logo", 3), ("black", 1), ("day", 5)))
        self.assertIsNone(after(("black", 2)))

    def test_two_neighbours_must_have_it(self):
        title, other = [(100.0, self.clip(("black", 3), (1, 4), ("black", 9)))], [(50.0, self.clip(("black", 3), (3, 4), ("black", 9)))]

        def find(*near, edges=(100.5, 116.0)):
            films = {"x": title, **{str(k): c for k, c in enumerate(near)}}
            with mock.patch.multiple(titles, clips=films.get, plain_around=lambda p, a, b, cards: edges, fade_in=lambda p, t: t, next_card=lambda p, t: None):
                return titles.find_title("x", [str(k) for k in range(len(near))])
        self.assertEqual((find(title, title, other)["start"], find(title, title, other)["end"]), (100.5, 116.0))
        self.assertIsNone(find(title, other, other))
        self.assertIsNone(find(title, title, edges=(100.5, 108.0)))      # too short to be worth a button
        self.assertIsNone(find(title, title, edges=None))

    def test_the_name_of_the_episode_after_the_title_can_be_read(self):
        title = [(100.0, self.clip(("black", 3), (1, 4), ("black", 9)))]

        def find(bare):
            with mock.patch.multiple(titles, clips=lambda p: title, fade_in=lambda p, t: t, next_card=lambda p, t: 1.0,
                                     plain_around=lambda p, a, b, cards: (100.0, 121.0) if cards else bare):
                got = titles.find_title("x", ["a", "b"])
            return got["end"], got.get("card_end")
        self.assertEqual(find((100.0, 115.0)), (115.0, 121.0))
        self.assertEqual(find(None), (121.0, None))                      # it touches the title
        self.assertEqual(find((100.0, 108.0)), (121.0, None))            # too short to be worth a button


class BrokenSound(unittest.TestCase):
    def test_other_sound_for_a_few_seconds_inside_the_opening(self):
        n = int(300 / intro.STEP)
        at = [int(s / intro.STEP) for s in (0, 17, 23.5, 212)]
        whole, split = [(at[0], at[3])], [(at[0], at[1]), (at[2], at[3])]
        self.assertLess(intro.consensus([whole] * 3 + [split] * 4, n)[0], 1.0)
        self.assertGreater(intro.consensus([whole] + [split] * 6, n)[0], 20.0)      # one episode alone proves nothing


class OwnCard(unittest.TestCase):
    """The name of the episode on a picture of its own, between the shared titles and the story."""

    def same(self, why, *gone, own=103.0, dark=1.0, extra=(), until=104.5):
        """The card of this episode is gone at `own`, that of each neighbour at `gone`. dark: seconds of black after the own card
        (the neighbours have one second). extra: more cuts in the neighbours."""
        def events(f):
            name, lo = f
            first = own if name == "x.mkv" else name
            a = round((first - lo) * refine.FPS)
            if why == "black":
                return [round((x - lo) * refine.FPS) for x in (extra if name != "x.mkv" else ())], [(a, a + round((dark if name == "x.mkv" else 1.0) * refine.FPS))]
            return sorted([a] + [round((x - lo) * refine.FPS) for x in (extra if name != "x.mkv" else ())]), []
        at = own + dark if why == "black" else own
        with mock.patch.multiple(refine, frames=lambda path, lo, length: (path, lo), events=events):
            return refine.same_moment("x.mkv", 100.0, at, why, [(x, 0.0) for x in gone], until)

    def test_the_card_goes_away_at_the_same_moment(self):
        for why in ("black", "cut"):
            self.assertTrue(self.same(why, 103.0, 103.1, 102.9), why)
            self.assertTrue(self.same(why, 103.0, 103.0, 105.2), why)        # two of three are enough
        self.assertTrue(self.same("black", 103.0, 103.0, 103.0, dark=3.5))   # the first scene starts in the dark

    def test_a_first_scene_is_no_card(self):
        for why in ("black", "cut"):
            self.assertFalse(self.same(why, 103.0, 104.1, 105.2), why)       # one of three
            self.assertFalse(self.same(why, 103.0, 105.2), why)              # one of two
            self.assertFalse(self.same(why, 103.0), why)                     # too few to tell
            self.assertFalse(self.same(why, 103.0, 103.0, until=102.0), why) # long after the music
        self.assertFalse(self.same("cut", 103.0, 103.0, extra=(102.0,)))     # several shots
        self.assertTrue(self.same("black", 103.0, 103.0, extra=(102.0,)))    # lights that flicker on the card; lettering() asks for its text
        self.assertFalse(self.same("audio", 103.0, 103.0))


class WalkBack(unittest.TestCase):
    def test_faint_text_and_plain_pictures_are_followed_a_few_seconds_only(self):
        class Long:
            def __init__(self, before):
                self.before = before

            def at(self, t):
                return (credits.CARD + 10, 0.3, 0.0) if t >= 1000 else self.before if t >= 850 else (0, 0.9, 0.0)
        for before in ((credits.FAINT, 0.9, 0.0), (0, 0.4, 0.0), (0, 0.05, 0.0)):
            self.assertGreaterEqual(credits.first_card(Long(before), 1000), 1000 - credits.BRIDGE - 3, before)


class BrokenReading(unittest.TestCase):
    def read(self, *runs):
        """runs: (first number, frames delivered, exit code) of each ffmpeg call. Every frame is filled with its number."""
        import media
        calls = iter(runs)

        def run(*a, **k):
            first, n, code = next(calls)
            return mock.Mock(returncode=code, stdout=b"".join(bytes([first + i]) * 8 for i in range(n)))
        with mock.patch.object(media.subprocess, "run", run):
            return [int(f[0, 0]) for f in media.frames("x.mkv", 0, 5, 1, 4, 2, gray=True)]

    def test_two_readings_are_never_mixed(self):
        self.assertEqual(self.read((90, 2, 1), (0, 5, 0)), [0, 1, 2, 3, 4])
        self.assertEqual(self.read((0, 5, 0)), [0, 1, 2, 3, 4])
        self.assertEqual(self.read((0, 0, 0), (0, 0, 0)), [])                 # past the end of the video: nothing, but no fault

    def test_a_failure_is_not_an_empty_answer(self):
        with self.assertRaisesRegex(RuntimeError, "damaged"):
            self.read((0, 2, 1), (0, 3, 1))

    def test_key_frames_skips_na_pts_and_falls_back_to_vsync(self):
        import media
        calls = []

        def run(cmd, **k):
            calls.append(cmd)
            if "-fps_mode" in cmd:
                return mock.Mock(returncode=1, stdout=b"", stderr=b"Unrecognized option 'fps_mode'")
            raw = b"".join(bytes([v]) * 8 for v in (10, 20, 30))
            err = b"pts_time:1.0\npts_time:NOPTS\npts_time:5.5\n"
            return mock.Mock(returncode=0, stdout=raw, stderr=err)
        with mock.patch.object(media.subprocess, "run", run):
            at, pics = media.key_frames("x.mkv", 10, 4, 2)
        self.assertEqual(list(at), [1.0, 5.5])
        self.assertEqual([int(p[0, 0]) for p in pics], [10, 30])
        self.assertIn("-vsync", calls[-1])


class MusicAndCards(unittest.TestCase):
    STORY, TEXT, BLACK, CUT = (0, 0.9, 0.0), (credits.CARD + 10, 0.3, 0.0), (0, 0.02, 0.0), (0, 0.9, 40.0)

    def answer(self, special, runs, segments=(), lights=()):
        """special: {second: reading}, everything else is story. lights: seconds at which text is only a flicker of lights."""
        class T:
            data = dict.fromkeys(range(990, 1000))

            def __init__(self, *a):
                pass

            def fetch(self, lo, hi):
                pass

            def at(self, t):
                return special.get(t, MusicAndCards.STORY)
        with mock.patch.multiple(credits, detect=mock.Mock(return_value={"segments": list(segments)}), logo_mask=mock.Mock(), Tape=T,
                                 snap=lambda p, t, k, d: (t, "audio"), walk_back=lambda p, t: t,
                                 flickers=lambda p, a, b, logo: int(a) in lights, behind_the_scenes=lambda p, t: None):
            return credits.refined_credits("x.mkv", 1000.0, runs)

    def test_lights_taken_for_names_give_way_to_the_real_names(self):
        special = {t: (credits.CARD + 10, 0.55, 5.0) for t in range(800, 822)}         # lights of a harbour behind the last scene
        special.update({t: self.TEXT for t in range(900, 1000)})
        self.assertEqual(self.answer(special, [], [(800.0, 1000.0)], lights=range(795, 825))["start"], 900.0)
        self.assertEqual(self.answer(special, [], [(800.0, 1000.0)])["start"], 800.0)      # real names before a scene stay

    def test_a_black_moment_does_not_turn_music_into_credits(self):
        music = [(830.0, 900.0, 0.9)]
        self.assertIsNone(self.answer({}, music))
        self.assertIsNone(self.answer({850: self.BLACK}, music))
        self.assertIsNone(self.answer({910: self.BLACK}, music))
        self.assertIsNone(self.answer({t: (0, 0.3, 0.0) for t in (840, 850, 860, 870, 880)}, music))      # dark shots
        self.assertIsNone(self.answer({850: self.TEXT, 851: self.TEXT}, music))                           # a sign
        self.assertIsNone(self.answer({t: self.TEXT for t in range(910, 920)}, music))                    # text after the music
        self.assertEqual(self.answer({t: self.TEXT for t in range(860, 890)}, music)["start"], 860.0)

    def test_music_after_the_credits_does_not_move_them(self):
        special = {t: self.TEXT for t in range(830, 870)}
        special.update({875: self.CUT, 880: self.CUT})
        got = self.answer(special, [(900.0, 950.0, 0.9)], [(830.0, 870.0)])
        self.assertEqual((got["start"], got["end"]), (830.0, 870.0))
        for more in ({t: (0, 0.3, 0.0) for t in (910, 915, 920, 925, 930)}, {920: self.TEXT, 921: self.TEXT}):
            self.assertEqual(self.answer({**special, **more}, [(900.0, 950.0, 0.9)], [(830.0, 870.0)])["start"], 830.0)

        self.assertEqual(self.answer({**special, **{t: self.TEXT for t in range(920, 924)}}, [(900.0, 950.0, 0.9)], [(830.0, 870.0)])["start"], 830.0)

    def test_dark_shots_and_signs_under_the_music(self):
        music, sign = [(830.0, 900.0, 0.9)], (credits.CARD + 10, 0.9, 0.0)
        self.assertIsNone(self.answer({t: (0, 0.3, 0.0) for t in range(850, 860)}, music))
        self.assertIsNone(self.answer({t: sign for t in range(850, 854)}, music))
        self.assertIsNone(self.answer({t: sign for t in (850, 851, 880, 881)}, music))
        self.assertIsNone(self.answer({t: sign for t in (850, 851, 855, 856, 861, 862)}, music))
        self.assertIsNone(self.answer({t: self.TEXT for t in (850, 851, 852)}, music))
        self.assertIsNone(self.answer({**{t: (0, 0.3, 0.0) for t in range(830, 839)}, **{t: sign for t in range(840, 847)}}, music))

    def test_a_scene_between_the_credits_is_not_skipped(self):
        got = self.answer({t: self.TEXT for t in [*range(930, 970), *range(980, 1000)]}, [], [(930.0, 968.0), (980.0, 1000.0)])
        self.assertEqual((got["start"], got["end"]), (930.0, 970.0))
        got = self.answer({t: self.TEXT for t in [*range(930, 990), *range(996, 1000)]}, [], [(930.0, 1000.0)])
        self.assertEqual((got["start"], got["end"]), (930.0, 990.0))

        weak = {974: (credits.FAINT, 0.9, 0.0)}                      # one weak reading inside the scene
        got = self.answer({**{t: self.TEXT for t in [*range(930, 970), *range(980, 1000)]}, **weak}, [], [(930.0, 968.0), (980.0, 1000.0)])
        self.assertEqual((got["start"], got["end"]), (930.0, 970.0))

    def test_a_sign_before_the_credits_does_not_replace_them(self):
        roll = {t: self.TEXT for t in range(930, 1000)}
        for first in (918, 920):
            got = self.answer({**roll, **{t: self.TEXT for t in range(first, 922)}}, [(930.0, 1000.0, 0.9)], [(930.0, 1000.0)])
            self.assertEqual((got["start"], got["end"]), (930.0, 1000.0), first)

        got = self.answer({**roll, **{t: self.TEXT for t in range(918, 922)}}, [], [(918.0, 1000.0)])      # the first detector took it too
        self.assertEqual((got["start"], got["end"]), (930.0, 1000.0))
        got = self.answer({t: self.TEXT for t in [930, 931, *range(940, 946), *range(954, 1000)]}, [], [(930.0, 1000.0)])
        self.assertEqual((got["start"], got["end"]), (954.0, 1000.0))

    def test_a_weak_reading_inside_the_credits_is_no_scene(self):
        for cells in (credits.FAINT, credits.CARD + 10):
            for again, end in ((955, 1000.0), (957, 950.0)):                 # from six seconds on it can be a scene, so the marker stops
                special = {**{t: self.TEXT for t in [*range(930, 950), *range(again, 1000)]}, 953: (cells, 0.9, 0.0)}
                got = self.answer(special, [], [(930.0, 1000.0)])
                self.assertEqual((got["start"], got["end"]), (930.0, end))

    def test_the_first_detector_starts_late(self):
        got = self.answer({t: self.TEXT for t in [*range(930, 950), *range(956, 1000)]}, [], [(948.0, 1000.0)])
        self.assertEqual((got["start"], got["end"]), (930.0, 950.0))
        got = self.answer({t: self.TEXT for t in [*range(930, 950), *range(960, 1000)]}, [], [(960.0, 1000.0)])
        self.assertEqual((got["start"], got["end"]), (930.0, 950.0))

    def test_one_name_and_a_long_pause(self):
        got = self.answer({t: self.TEXT for t in [930, 931, *range(938, 1000)]}, [], [(930.0, 1000.0)])
        self.assertEqual((got["start"], got["end"]), (938.0, 1000.0))

    def test_a_short_find_without_any_text(self):
        self.assertIsNone(self.answer({}, [], [(930.0, 932.0)]))

    def test_a_card_of_a_moment_is_not_the_end(self):
        self.assertIsNone(self.answer({930: self.TEXT, 931: self.TEXT}, [], [(930.0, 932.0)]))

    def test_a_logo_after_the_last_scene(self):
        special = {t: self.TEXT for t in [*range(930, 985), 998, 999]}
        self.assertEqual(self.answer(special, [], [(930.0, 1000.0)])["end"], 985.0)

    def test_one_weak_reading_does_not_hide_the_last_scene(self):
        for weak in ((credits.FAINT, 0.9, 0.0), (0, 0.3, 0.0)):              # a flicker of text, a dim picture
            got = self.answer({**{t: self.TEXT for t in range(930, 992)}, 996: weak}, [], [(930.0, 1000.0)])
            self.assertEqual((got["start"], got["end"]), (930.0, 992.0))
            got = self.answer({**{t: self.TEXT for t in [*range(930, 985), *range(996, 1000)]}, 990: weak}, [], [(930.0, 1000.0)])      # a logo after it
            self.assertEqual((got["start"], got["end"]), (930.0, 985.0))
            for first in (994, 995, 996):                                    # a short last scene
                got = self.answer({**{t: self.TEXT for t in range(930, first)}, 997: weak}, [], [(930.0, 1000.0)])
                self.assertEqual((got["start"], got["end"]), (930.0, float(first)))
            got = self.answer({**{t: self.TEXT for t in [*range(930, 984), *range(992, 1000)]}, 988: weak}, [], [(930.0, 1000.0)])      # a long logo
            self.assertEqual((got["start"], got["end"]), (930.0, 984.0))

    def test_names_that_are_hard_to_read_stay_credits(self):
        for cells in (credits.CARD - 1, credits.CARD + 10):
            weak = (cells, 0.9, 0.0)
            for clear, faint in ((range(970, 972), range(974, 1000, 6)), (range(930, 954), range(956, 1000, 6)),
                                 (range(930, 950), range(952, 1000, 4)), (range(930, 970), range(972, 1000, 4))):
                got = self.answer({**{t: self.TEXT for t in clear}, **dict.fromkeys(faint, weak)}, [], [(float(clear[0]), 1000.0)])
                self.assertEqual(got["start"], float(clear[0]))
                self.assertGreaterEqual(got["end"], clear[-1] + 1.0)         # the clear names are always inside

    WEAK = ((credits.FAINT, 0.9, 0.0), (credits.CARD - 1, 0.9, 0.0), (credits.CARD + 10, 0.9, 0.0), (0, 0.3, 0.0))

    def test_a_pause_near_the_end_of_the_names(self):
        """It looks the same as a last scene before a logo, so it stays outside the marker, which takes the longer card."""
        for weak in self.WEAK:
            for begin, want in ((930, (930.0, 986.0)), (980, (993.0, 1000.0))):
                got = self.answer({**{t: self.TEXT for t in [*range(begin, 986), *range(993, 1000)]}, 989: weak}, [], [(float(begin), 1000.0)])
                self.assertEqual((got["start"], got["end"]), want)
            for begin, pause, at, again in ((982, 984, 986, 992), (980, 982, 986, 992), (980, 984, 988, 993)):
                got = self.answer({**{t: self.TEXT for t in [*range(begin, pause), *range(again, 1000)]}, at: weak}, [], [(float(begin), 1000.0)])
                self.assertEqual((got["start"], got["end"]), (float(again), 1000.0))

    def test_no_scene_beside_a_short_card_or_between_names_is_inside_the_marker(self):
        def names(*spans, **more):
            return {**{t: self.TEXT for a, b in spans for t in range(a, b)}, **{int(k[1:]): v for k, v in more.items()}}
        for weak in self.WEAK:
            for special, segments, want in (
                    (names((980, 986), (994, 1000), t990=weak), [(980.0, 1000.0)], (980.0, 986.0)),
                    (names((972, 978), (984, 988), (996, 1000), t992=weak), [(972.0, 1000.0)], (972.0, 978.0)),
                    (names((930, 970), (978, 1000), t974=weak), [(930.0, 1000.0)], (930.0, 970.0)),
                    (names((930, 979), (987, 1000), t983=weak), [(930.0, 1000.0)], (930.0, 979.0)),
                    (names((930, 989), t989=self.BLACK, t990=self.WEAK[0], t996=weak), [(930.0, 1000.0)], (930.0, 991.0))):
                got = self.answer(special, [], segments)
                self.assertEqual((got["start"], got["end"]), want)

    def test_the_last_second_of_a_scene_may_be_the_weak_one(self):
        for weak in ((credits.FAINT, 0.9, 0.0), (credits.CARD - 1, 0.9, 0.0), (0, 0.3, 0.0)):
            for logo in (996, 988):
                special = {**{t: self.TEXT for t in [*range(930, logo - 6), *range(logo, 1000)]}, logo - 1: weak}
                got = self.answer(special, [], [(930.0, 1000.0)])
                self.assertEqual((got["start"], got["end"]), (930.0, logo - 6.0), (weak, logo))

    def test_a_scene_after_names_that_are_never_clear_is_not_skipped(self):
        for cells in (0, credits.FAINT, 12, credits.CARD - 1, credits.CARD):
            weak = (cells, 0.3, 0.0)                                         # plain cards; only the logo after the scene is easy to read
            for begin, scene, logo in ((978, 986, 994), (930, 982, 996)):
                special = {**dict.fromkeys(range(begin, scene), weak), **{t: self.TEXT for t in range(logo, 1000)}}
                got = self.answer(special, [], [(float(begin), 1000.0)])
                self.assertEqual((got["start"], got["end"]), (float(begin), float(scene)), cells)
        for cells in (12, credits.CARD - 1, credits.CARD):                   # one short card, a pause, then the names
            special = dict.fromkeys([930, 931, *range(938, 1000)], (cells, 0.3, 0.0))
            got = self.answer(special, [], [(930.0, 1000.0)])
            self.assertEqual((got["start"], got["end"]), (938.0, 1000.0), cells)
            for logo in (996, 998):                                          # a scene and a clear logo after them do not take the marker
                special = {**dict.fromkeys([930, 931, *range(938, 982)], (cells, 0.3, 0.0)), **{t: self.TEXT for t in range(logo, 1000)}}
                got = self.answer(special, [], [(930.0, 1000.0)])
                self.assertEqual((got["start"], got["end"]), (938.0, 982.0), (cells, logo))

    def test_a_weak_reading_after_the_names_does_not_cost_the_marker(self):
        music = [(960.0, 1000.0, 0.9)]
        for weak in self.WEAK:
            roll = {**{t: self.TEXT for t in [*range(960, 970), *range(974, 984), *range(988, 991)]}, 996: weak}
            sign = {**{t: self.TEXT for t in range(900, 924)}, 930: self.CUT, 937: self.CUT}      # a text in the story before it
            for special, segments in ((roll, []), ({**roll, **sign}, [(900.0, 922.0)])):
                got = self.answer(special, music, segments)
                self.assertEqual((got["start"], got["end"]), (960.0, 991.0))

    def test_no_second_of_a_last_scene_is_inside_the_marker(self):
        """(first second of the scene, weak reading in it, first second of the logo)"""
        cases = [(990, 993, 997), (988, 991, 995), (991, 994, 997), (984, 988, 992), (984, 988, 993), (983, 987, 991), (985, 990, 996),
                 (994, 999, 1000), (995, 999, 1000), (996, 999, 1000), *((s, 993, 1000) for s in range(988, 993)),
                 *((s, 997, 1000) for s in range(985, 997)), *((990, w, 997) for w in range(991, 996))]
        for weak in self.WEAK:
            for scene, at, logo in cases:
                got = self.answer({**{t: self.TEXT for t in [*range(930, scene), *range(logo, 1000)]}, at: weak}, [], [(930.0, 1000.0)])
                self.assertEqual((got["start"], got["end"]), (930.0, float(scene)), (weak, scene, at, logo))
            moving = {**{t: self.TEXT for t in [*range(930, 985), *range(995, 998)]}, 989: weak}               # a logo that ends in motion
            self.assertEqual(self.answer(moving, [], [(930.0, 1000.0)])["end"], 985.0)
            plain = {**{t: self.TEXT for t in range(930, 983)}, 987: weak, **{t: (0, 0.3, 0.0) for t in range(991, 1000)}}      # one without text
            self.assertEqual(self.answer(plain, [], [(930.0, 1000.0)])["end"], 983.0)


class SideBySide(unittest.TestCase):
    def test_a_long_stretch_gives_the_same_readings_as_one_second_after_the_other(self):
        def frames(path, start, length, fps, w, h):
            """Every chunk delivers one second too many, and that one looks different from the real one. Later chunks answer first."""
            time.sleep(max(0.0, (200 - start) / 4000))
            n = int(length)
            for k in range(n + 1):
                yield np.full((h, w, 3), (int(start) + k) % 200 + (50 if k == n else 0), np.uint8)
        with mock.patch.object(credits.media, "frames", frames), \
                mock.patch.object(credits, "text_map", lambda f: np.full((2, 2), f[0, 0, 0] % 2 == 1)):
            slow, fast = (credits.Tape("x.mkv", 190.5, np.zeros((2, 2), bool)) for _ in range(2))
            for tape in (slow, fast):
                tape.at(189)                                                 # the end of the file is read first
            for t in range(33, 190):
                slow.at(t)
            fast.fetch(33, 190)
            self.assertEqual(fast.data, slow.data)
            self.assertEqual(sorted(fast.data)[0], 20)

    def test_a_reading_that_fails_is_not_swallowed(self):
        def frames(*a):
            raise RuntimeError("the video cannot be read, the file may be damaged")
            yield
        with mock.patch.object(credits.media, "frames", frames):
            tape = credits.Tape("x.mkv", 100.0, None)
            tape.fetch(0, 100)
            self.assertEqual(tape.data, {})                                  # nothing is made up
            with self.assertRaisesRegex(RuntimeError, "damaged"):
                credits.first_scene(tape, 0, 100, 100.0)

    def test_a_chunk_nobody_needs_may_fail(self):
        def frames(path, start, length, fps, w, h):
            """The chunk before 80 delivers second 80 as well, so the chunk that begins there is never needed."""
            if start >= 79:
                raise RuntimeError("the video cannot be read, the file may be damaged")
            for k in range(int(length) + 1):
                yield np.full((h, w, 3), int(start) + k, np.uint8)
        with mock.patch.object(credits.media, "frames", frames), \
                mock.patch.object(credits, "text_map", lambda f: np.full((2, 2), f[0, 0, 0] % 2 == 1)):
            slow, fast = (credits.Tape("x.mkv", 200.0, np.zeros((2, 2), bool)) for _ in range(2))
            for t in range(20, 81):
                slow.at(t)
            fast.fetch(20, 81)
            for t in range(20, 81):
                fast.at(t)
            self.assertEqual(fast.data, slow.data)
            self.assertIn(80, fast.data)
            with self.assertRaisesRegex(RuntimeError, "damaged"):
                fast.at(81)

    def test_a_lost_drive_is_reported_after_a_few_readings(self):
        calls = []

        def frames(path, start, *a):
            calls.append(start)
            raise RuntimeError("reading the video took too long")
            yield
        with mock.patch.object(credits.media, "frames", frames), self.assertRaisesRegex(RuntimeError, "too long"):
            credits.first_scene(credits.Tape("x.mkv", 6000.0, None), 5000, 5800, 6000.0)
        self.assertLessEqual(len(calls), 5)                                  # one per worker and the one that reports it

    def test_after_a_failure_the_rest_is_read_like_before(self):
        def frames(path, start, length, fps, w, h):
            """The first try of the chunk at 60 fails. Every chunk delivers one second too many, which looks different."""
            if start == 59 and not tried:
                tried.append(start)
                raise RuntimeError("reading the video took too long")
            for k in range(int(length) + 1):
                yield np.full((h, w, 3), int(start) + k + (50 if k == int(length) else 0), np.uint8)
        with mock.patch.object(credits.media, "frames", frames), \
                mock.patch.object(credits, "text_map", lambda f: np.full((2, 2), f[0, 0, 0] % 2 == 1)):
            slow, fast = (credits.Tape("x.mkv", 200.0, np.zeros((2, 2), bool)) for _ in range(2))
            tried = [0]                                                      # nothing fails for the slow one
            for t in range(20, 160):
                slow.at(t)
            tried = []
            fast.fetch(20, 160)
            for t in range(20, 160):
                fast.at(t)
            self.assertEqual(tried, [59])
            self.assertEqual(fast.data, slow.data)


class LastSeconds(unittest.TestCase):
    def tape(self, story_from):
        class T:
            data = {t: 0 for t in range(960, 1000)}

            def fetch(self, lo, hi):
                pass

            def at(self, t):
                return (0, 0.8, 0.0) if t >= story_from else (credits.CARD, 0.2, 0.0)
        return T()

    def test_a_scene_after_the_credits_is_not_skipped(self):
        self.assertEqual(credits.first_scene(self.tape(985), 900, 1000.0, 1000.0), 985.0)
        self.assertIsNone(credits.first_scene(self.tape(2000), 900, 1000.0, 1000.0))          # credits to the very end
        self.assertIsNone(credits.first_scene(self.tape(985), 900, 970.0, 1000.0))            # the end was found already
        self.assertEqual(credits.first_scene(self.tape(955), 900, 1000.0, 1000.0), 955.0)     # a long last scene
        cut = self.tape(994)                                                                  # no pictures after 994: that is no scene
        cut.data = dict.fromkeys(range(980, 994), 0)
        self.assertIsNone(credits.first_scene(cut, 900, 1000.0, 1000.0))
        closing = self.tape(985)
        seen = closing.at
        closing.at = lambda t: (0, 0.0, 0.0) if t >= 998 else seen(t)
        self.assertEqual(credits.first_scene(closing, 900, 1000.0, 1000.0), 985.0)            # the file closes with black

    def test_the_longest_matching_folder_wins(self):
        maps = [("/media", "H:/series"), ("/media/private", "D:/private")]
        self.assertEqual(server.local_path("/media/private/a.mkv", maps), "D:/private/a.mkv")
        self.assertEqual(server.local_path("/media/privates/a.mkv", maps), "H:/series/privates/a.mkv")

    def test_folders_file(self):
        with tempfile.TemporaryDirectory() as d:
            f = os.path.join(d, "folders.txt")
            with mock.patch.object(server, "FOLDERS", f):
                self.assertEqual(server.folders(), [])
                for enc in ("utf-8", "utf-16"):
                    with open(f, "w", encoding=enc) as h:
                        h.write("# note\n/media = H:/series\nbroken line\n")
                    self.assertEqual(server.local_path("/media/a.mkv", server.folders()), "H:/series/a.mkv", enc)


class PlexStyle(unittest.TestCase):
    def test_default_answer_is_kept_as_it_is(self):
        found = {"segments": [(2400.123, 2450.0), (2500.456, 2600.0)]}
        with mock.patch.object(credits, "detect", return_value=found):
            got = credits.find_credits("x.mkv", 2600.0)
        self.assertEqual((got["start"], got["end"]), (2500.456, 2600.0))
        self.assertEqual(len(got["segments"]), 2)

    def test_nothing_found_means_no_marker(self):
        with mock.patch.object(credits, "detect", return_value={"segments": []}):
            self.assertIsNone(credits.find_credits("x.mkv", 2600.0))

    def test_cpu_can_be_forced(self):
        with mock.patch.dict(os.environ, {"SKIPMARK_DEVICE": "cpu"}):
            self.assertIsNone(plex_credits._on_gpu())

    def test_broken_opencl_device_falls_back_to_cpu(self):
        with mock.patch.dict(os.environ, {"SKIPMARK_DEVICE": ""}), \
                mock.patch.object(plex_credits.cv2.ocl, "haveOpenCL", return_value=True), \
                mock.patch.object(plex_credits.cv2.ocl.Device, "getDefault", side_effect=plex_credits.cv2.error("no device")):
            self.assertIsNone(plex_credits._on_gpu())

    def test_processor_takes_over_when_the_card_stops(self):
        card, cpu = mock.Mock(), mock.Mock()
        card.forward.side_effect = plex_credits.cv2.error("device lost")
        cpu.forward.return_value = np.ones((1, 1, 2, 2))
        with mock.patch.multiple(plex_credits, NET=card, DEVICE="some card"), mock.patch.object(plex_credits.cv2.dnn, "readNet", return_value=cpu), \
                mock.patch.object(plex_credits.sys, "stderr"):
            self.assertEqual(plex_credits.scores(None).shape, (2, 2))
            self.assertEqual(plex_credits.DEVICE, "CPU")

    def test_both_modes_have_their_own_saved_result(self):
        with tempfile.TemporaryDirectory() as d:
            f = os.path.join(d, "x.mkv")
            open(f, "w").close()
            self.assertNotEqual(skipmark.cache_file(f, []), skipmark.cache_file(f, [], refine=True))


class SharedPicture(unittest.TestCase):
    def test_two_dark_scenes_are_not_the_same_picture(self):
        rnd = np.random.default_rng(1)
        a, b = (rnd.integers(0, 24, (4, shared.H, shared.W), dtype=np.uint8) for _ in range(2))
        self.assertFalse(shared.alike(a, b).any())
        self.assertTrue(shared.alike(a, a + 2).all())
        self.assertTrue(shared.alike(np.zeros_like(a), np.ones_like(a)).all())      # black is black

    def test_start_of_the_equal_stretch(self):
        same = np.zeros(200, bool)
        same[20:24] = True                      # a short coincidence
        same[80:200] = True
        same[100:103] = False                   # a name that differs
        self.assertEqual(shared.first_equal(same), 80)

    def test_black_gap_before_the_closing_picture_belongs_to_it(self):
        clip = np.full((20, shared.H, shared.W), 120, np.uint8)
        self.assertEqual(shared.black_before(clip), 0)
        clip[12:] = 3
        self.assertEqual(shared.black_before(clip), 8)
        self.assertEqual(shared.black_before(clip[:0]), 0)
        clip[18:] = 120                         # the closing picture is already in the last two frames
        self.assertEqual(shared.black_before(clip), 8)
        clip[15:] = 120                         # black, then five frames of picture: not a gap that leads into the credits
        self.assertEqual(shared.black_before(clip), 0)

    def test_opening_starts_where_the_pictures_become_equal(self):
        story, titles = np.zeros(80, bool), np.ones(100, bool)
        with mock.patch.object(shared, "equal_frames", return_value=[np.concatenate([story, titles])] * 2):
            self.assertEqual(shared.opening_start("x.mkv", 100.0, [("a", 0), ("b", 0)]), 100.0)
            self.assertIsNone(shared.opening_start("x.mkv", 95.0, [("a", 0)] * 5))      # two of five neighbours are not enough
        with mock.patch.multiple(shared, equal_frames=mock.Mock(return_value=[np.concatenate([titles, story])] * 2),
                                 lettered=lambda path, lo, length, fps: np.ones(int(length * fps) + 1, bool)):
            self.assertEqual(shared.opening_last("x.mkv", 100.0, [("a", 0), ("b", 0)]), 100.0)

    def test_names_of_its_own_at_the_edges_of_the_opening(self):
        for first, want in ((103, 103.0), (107, None), (118, None)):      # far from the sound the picture does not move the start
            def frames(path, pairs, lo, length, fps, soft):
                return [np.arange(lo, lo + length, 1 / fps) >= first] * 2
            with mock.patch.multiple(shared, equal_frames=frames, lettered=lambda path, lo, length, fps: np.full(int(length * fps), 2)):
                got = shared.opening_start("x.mkv", 100.0, [("a", 0), ("b", 0)])
            self.assertEqual(got and round(got), want, first)
        others = [("n%d.mkv" % k, None) for k in range(7)]
        for last, want in ((98.0, 110.0), (90.0, 110.0), (104.0, 104.0)):  # changing names, then a clear cut with the end of the music
            with mock.patch.multiple(skipmark, shared_sound=lambda *a: (60.0 - skipmark.LAG, 110.0 - skipmark.LAG, 7), opening_pairs=lambda *a, **k: [],
                                     same_opening=lambda *a: ["n0.mkv", "n1.mkv"], opening_start=lambda *a: None, opening_last=lambda *a: last,
                                     own_picture=lambda *a: True, same_moment=lambda *a: False, shared_card=lambda *a, **k: None,
                                     opening_edge=lambda p, t, kind, d, exact=False, pairs=(): (t, "cut")):
                self.assertEqual(skipmark.find_intro("x.mkv", 2600.0, [], others)["end"], want, last)

    def test_titles_that_go_on_after_the_shared_sound(self):
        def frames(path, pairs, lo, length, fps, soft):       # the same picture until second 170, the shared sound ends at 100
            return [np.arange(lo, lo + length, 1 / fps) < 170] * 2
        with mock.patch.multiple(shared, equal_frames=frames, lettered=lambda path, lo, length, fps: np.ones(int(length * fps) + 1, bool)):
            self.assertAlmostEqual(shared.opening_last("x.mkv", 100.0, [("a", 0), ("b", 0)]), 170.0, delta=0.15)

    def test_music_under_different_scenes_is_not_an_opening(self):
        for shares, want in (((0.0, 0.0, 0.0), False), ((0.6, 0.5, 0.6), True), ((0.9, 0.0, 0.0), False), ((), False)):
            self.assertEqual(self.opening_with(shares), want, shares)

    def opening_with(self, shares, end=187.0):
        """same_opening() when neighbour k shows the same picture for shares[k] of the time."""
        def frames(path, pairs, lo, length, fps=shared.FPS, soft=False):
            return [np.arange(int(length * fps)) < length * fps * share for share, _ in pairs]
        with mock.patch.object(shared, "equal_frames", frames):
            return bool(shared.same_opening("x.mkv", 148.0, end, [(v, 0.0) for v in shares], len(shares)))

    def test_a_season_with_two_versions_of_its_opening(self):
        self.assertTrue(self.opening_with((0.9, 0.1, 0.1, 0.9, 0.9, 0.9, 0.9)))        # the closest neighbours have the other version
        self.assertFalse(self.opening_with((0.0,) * 7))

    def test_a_version_of_the_opening_that_only_two_episodes_have(self):
        self.assertTrue(self.opening_with((0.1, 0.6, 0.1, 0.0, 0.0, 0.0, 0.0)))
        self.assertFalse(self.opening_with((0.1, 0.4, 0.1, 0.0, 0.0, 0.0, 0.0)))       # not the same for half of the time
        self.assertFalse(self.opening_with((0.6, 0.0, 0.0, 0.0)))                      # too few neighbours to say so
        self.assertFalse(self.opening_with((0.6,) + (0.0,) * 6, end=170.0))            # too short

    def test_a_dark_last_scene_is_not_the_black_gap(self):
        scene = np.full((20, shared.H, shared.W), 6, np.uint8)
        scene[:, 10:16, 20:30] = 27                    # a man with a lantern in a dark doorway
        self.assertEqual(shared.black_before(scene), 0)
        self.assertEqual(shared.black_before(np.full((20, shared.H, shared.W), 24, np.uint8)), 20)      # black at a raised level

    def picture(self, *seed):
        return np.random.default_rng(zlib.crc32(repr(seed).encode())).integers(30, 220, (shared.H, shared.W)).astype(np.uint8)

    def test_closing_picture_out_of_step_with_the_music(self):
        def grab(path, start, length, fps=shared.FPS):         # the titles begin at second 30, in the neighbours at 31
            begin = 30 if path == "x.mkv" else 31
            times = [start + k / fps + 1e-6 for k in range(int(round(length * fps)))]
            return np.stack([self.picture("titles", int(t - begin)) if t >= begin else self.picture(path, int(t)) for t in times])
        with mock.patch.object(shared, "grab", grab):
            pairs = [("a.mkv", 0.0), ("b.mkv", 0.0)]
            mine, others = shared.side_by_side("x.mkv", pairs, 15.0, 40.0)
            for (_, shift), first in shared.drifted(mine, others):
                self.assertAlmostEqual(shift, 1.0, delta=0.21)
                self.assertAlmostEqual(15 + first / shared.FPS, 30.0, delta=0.21)
            self.assertEqual(len(shared.drifted(mine, others)), 2)
            for lo in (15.0, 1.0):                             # the wider reading gives the same answer as one made for it, also near the start
                one, two = shared.in_step(*shared.side_by_side("x.mkv", pairs, lo, 40.0)), shared.equal_frames("x.mkv", pairs, lo, 40.0)
                self.assertEqual([len(x) for x in one], [200, 200])
                self.assertTrue(all((p == q).all() for p, q in zip(one, two)))
        with mock.patch.object(shared, "grab", lambda path, start, length, fps=shared.FPS: np.zeros((int(length * fps), shared.H, shared.W), np.uint8)):
            self.assertEqual(shared.drifted(*shared.side_by_side("x.mkv", pairs, 15.0, 40.0)), [])       # black is alike everywhere

    def test_the_cut_that_opens_a_fast_title(self):
        def film(shared_title):
            def frames(path, start, length):                   # the cut comes two frames later in the neighbours
                cut = 98 if path == "x.mkv" else 98 + 2 / shared.FINE
                times = [start + k / shared.FINE + 1e-6 for k in range(int(round(length * shared.FINE)))]
                return np.stack([self.picture("title" if shared_title else path + "after") if t >= cut else self.picture(path) for t in times]).astype(np.int16)
            return frames
        for shared_title, want in ((True, 98.0), (False, 100.0)):      # a cut at the same moment into other pictures says nothing
            with mock.patch.object(shared, "frames", film(shared_title)):
                self.assertAlmostEqual(shared.shared_cut("x.mkv", 100.0, [("a.mkv", 0.0), ("b.mkv", 0.0)]), want, delta=0.1)

    def test_two_neighbours_are_enough_when_the_picture_agrees(self):
        others = [("n%d.mkv" % k, None) for k in range(7)]
        with mock.patch.multiple(skipmark, exact_runs=mock.Mock(return_value=[]), consensus=mock.Mock(return_value=(100.0, 160.0, 2)),
                                 opening_pairs=mock.Mock(return_value=[]), opening_start=mock.Mock(return_value=None),
                                 opening_last=mock.Mock(return_value=None), opening_edge=lambda p, t, kind, d, exact=False, pairs=(): (t, "cut")):
            with mock.patch.object(skipmark, "same_opening", return_value=["n0.mkv", "n1.mkv"]):
                self.assertEqual(skipmark.find_intro("x.mkv", 2600.0, [], others)["confidence"], "medium")
            with mock.patch.object(skipmark, "same_opening", return_value=[]):
                self.assertIsNone(skipmark.find_intro("x.mkv", 2600.0, [], others))

    def test_same_opening_in_another_brightness(self):
        a = np.random.default_rng(3).integers(40, 120, (4, shared.H, shared.W)).astype(np.float32)
        brighter = a * 1.3 + 10
        self.assertFalse(shared.alike(a, brighter).any())
        self.assertTrue(shared.alike(a, brighter, any_tone=True).all())
        self.assertFalse(shared.alike(a, brighter[:, ::-1], any_tone=True).any())      # another picture stays another picture

    def test_a_long_fade_in_from_black_is_not_skipped(self):
        import refine
        def clip(black):                                   # titles, black, story; the shared picture ends 3 s into the clip
            f = np.full((12 * refine.FPS, refine.H, refine.W), 120, np.int16)
            f[3 * refine.FPS:int((3 + black) * refine.FPS)] = 0
            return f
        for black, want in ((2, 102.0), (3, 103.0), (8, 104.0)):
            f = clip(black)
            with mock.patch.multiple(refine, frames=mock.Mock(return_value=f), lettered=mock.Mock(return_value=f.max(axis=(1, 2)) >= refine.LETTERING)):
                self.assertAlmostEqual(refine.opening_edge("x.mkv", 100.0, "end", 3000.0, exact=True)[0], want, delta=0.1)

    def test_small_lettering_on_black_is_still_a_title(self):
        def frames(path, pairs, lo, length, fps, soft):    # equal until 110; a tiny line of text on black from 104 on
            return [np.arange(lo, lo + length, 1 / fps) < 110] * 2
        def grab(path, lo, length, fps=shared.FPS):
            f = np.zeros((int(round(length * fps)), shared.H, shared.W), np.uint8)
            f[:, 20, 30:33] = 85
            return f
        with mock.patch.multiple(shared, equal_frames=frames, lettered=lambda path, lo, length, fps: grab(path, lo, length, fps).max(axis=(1, 2)) >= refine.LETTERING):
            self.assertAlmostEqual(shared.opening_last("x.mkv", 100.0, [("a", 0), ("b", 0)]), 110.0, delta=0.3)

    def test_the_name_of_the_episode_on_black_is_skipped_too(self):
        import refine
        f = np.full((19 * refine.FPS, refine.H, refine.W), 120, np.int16)      # titles, 12 s black with a small line at 8 to 11 s, story
        f[3 * refine.FPS:15 * refine.FPS] = 0
        f[10 * refine.FPS:14 * refine.FPS, 20, 30:33] = 85
        with mock.patch.multiple(refine, frames=mock.Mock(return_value=f), lettered=mock.Mock(return_value=f.max(axis=(1, 2)) >= refine.LETTERING)):
            self.assertAlmostEqual(refine.opening_edge("x.mkv", 100.0, "end", 3000.0, pairs=[("a", 0), ("b", 0)])[0], 112.0, delta=0.1)

    def test_a_date_in_the_story_is_not_skipped(self):
        F = refine.FPS
        name, date = slice(4 * F, 8 * F), slice(11 * F, 14 * F)
        lit = np.zeros(16 * F, bool); lit[name] = lit[date] = True
        named = np.zeros(16 * F, bool); named[name] = True
        self.assertEqual(refine.after_cards(lit, [named] * 3, 1 * F, 16 * F), (8 * F - 1, 11 * F))     # the name, then stop before the date
        only = np.zeros(16 * F, bool); only[date] = True
        self.assertEqual(refine.after_cards(only, [named] * 3, 1 * F, 16 * F), (1 * F, 11 * F))        # only this episode shows it: story
        self.assertEqual(refine.after_cards(np.zeros(16 * F, bool), [], 1 * F, 16 * F), (1 * F, 16 * F))

    def test_black_after_the_titles_is_not_a_title(self):
        def frames(path, pairs, lo, length, fps, soft):    # equal until 110, black in every episode from 104 on
            return [np.arange(lo, lo + length, 1 / fps) < 110] * 2
        def grab(path, lo, length, fps=shared.FPS):
            t = np.arange(lo, lo + length - 1e-6, 1 / fps)
            return np.where(t < 104, 120, 0)[:, None, None] * np.ones((1, shared.H, shared.W), np.uint8)
        with mock.patch.multiple(shared, equal_frames=frames, lettered=lambda path, lo, length, fps: grab(path, lo, length, fps).max(axis=(1, 2)) >= refine.LETTERING):
            self.assertAlmostEqual(shared.opening_last("x.mkv", 100.0, [("a", 0), ("b", 0)]), 104.0, delta=0.3)

    def whole_way(self, kind):
        """find_intro() on drawn videos: the same titles from 60 to 100 in every episode, then what `kind` says."""
        import zlib
        import media
        dates = {"date": (102, 105, 110), "early date": (101, 105, 110), "date in long black": (102, 105, 127)}

        begin = 84 if kind.startswith("short opening") else 60

        def video(path, start, length, fps, w, h, gray=False, bars=False):
            for k in range(int(round(length * fps))):
                t = start + k / fps + 1e-6
                me = path == "x.mkv"
                if begin <= t < {"early story": 99, "short black": 99, "own shot": 96, "music over story": 96, "long music over story": 92, "short opening": 95, "short opening into story": 95, "short opening into black": 95}.get(kind, 100):
                    seed = int(t * 2)
                elif (kind == "early story" and 99 <= t < 104) or (kind == "short opening into story" and t >= 95) or (kind == "short black" and t >= 99 and not (me and 101 <= t < 102)):
                    seed = zlib.crc32(path.encode())
                elif (kind == "common again" and 104 <= t < 108) or (kind == "own shot" and 101 <= t < 108):
                    seed = int(t * 2)
                elif (kind in dates and 100 <= t < dates[kind][2]) or (kind in ("late black", "early story") and me and 104 <= t < 110) \
                        or (kind == "short black" and me and 101 <= t < 102) or (kind == "short opening into black" and 100 <= t < 102) or (kind in ("name and date", "name touching date") and 100 <= t < 110):
                    f = np.zeros((h, w), np.uint8)
                    if (kind == "name and date" and (101 <= t < 103 or (me and 103.5 <= t < 106))) \
                            or (kind == "name touching date" and 101 <= t < 104):
                        f[int(h * .5), int(w * (.3 if me else .5)):int(w * (.45 if me else .7))] = 200
                    if kind == "name touching date" and me and 104 <= t < 106:
                        f[int(h * .5), int(w * .5):int(w * .7)] = 200
                    if kind in dates and me and dates[kind][0] <= t < dates[kind][1]:
                        f[int(h * .55), int(w * .4):int(w * .55)] = 200
                    yield f
                    continue
                else:
                    seed = zlib.crc32(path.encode()) + int(t)
                yield np.kron(np.random.default_rng(seed).integers(30, 220, (9, 16)), np.ones((h // 9, w // 16))).astype(np.uint8)
        pairs = [("a.mkv", 0.0), ("b.mkv", 0.0), ("c.mkv", 0.0)]
        with mock.patch.object(media, "frames", video), \
             mock.patch.multiple(skipmark, exact_runs=mock.Mock(return_value=[]), opening_pairs=mock.Mock(return_value=pairs),
                                 consensus=mock.Mock(return_value=(begin - intro.LAG, 100 - intro.LAG, 3)),
                                 lettering=mock.Mock(return_value=False)):
            return skipmark.find_intro("x.mkv", 2600.0, [], [(f, None) for f, _ in pairs])

    def test_whole_way_a_date_only_this_episode_has_stays(self):
        self.assertAlmostEqual(self.whole_way("date")["end"], 102.0, delta=0.3)

    def test_whole_way_other_dates(self):
        self.assertAlmostEqual(self.whole_way("early date")["end"], 101.0, delta=0.3)
        self.assertAlmostEqual(self.whole_way("date in long black")["end"], 102.0, delta=0.3)

    def test_whole_way_a_date_right_after_the_name_of_the_episode_stays(self):
        got = self.whole_way("name and date")
        self.assertAlmostEqual(got["end"], 101.0, delta=0.3)             # in front of the name, however small it is
        self.assertAlmostEqual(got["card_end"], 103.5, delta=0.6)

    def test_whole_way_a_date_that_touches_the_name_stays(self):
        got = self.whole_way("name touching date")
        self.assertAlmostEqual(got["end"], 101.0, delta=0.3)
        self.assertAlmostEqual(got["card_end"], 104.0, delta=0.4)

    def test_whole_way_a_short_black_gap_after_the_first_shot(self):
        self.assertAlmostEqual(self.whole_way("short black")["end"], 99.0, delta=0.5)

    def test_whole_way_a_short_opening_with_a_last_shot_of_its_own_is_kept(self):
        got = self.whole_way("short opening")
        self.assertAlmostEqual(got["start"], 84.0, delta=0.5)
        self.assertGreaterEqual(got["end"], 96.0)

    def test_whole_way_a_short_opening_that_fades_to_black_is_kept(self):
        got = self.whole_way("short opening into black")
        self.assertAlmostEqual(got["start"], 84.0, delta=0.5)
        self.assertAlmostEqual(got["end"], 102.0, delta=0.3)

    def test_whole_way_a_short_opening_that_runs_into_the_story_gets_no_marker(self):
        self.assertIsNone(self.whole_way("short opening into story"))

    def test_whole_way_music_goes_on_for_many_seconds(self):
        self.assertAlmostEqual(self.whole_way("long music over story")["end"], 92.0, delta=0.5)

    def test_whole_way_music_goes_on_for_seconds(self):
        self.assertAlmostEqual(self.whole_way("music over story")["end"], 96.0, delta=0.5)

    def test_whole_way_music_over_the_first_scene(self):
        self.assertAlmostEqual(self.whole_way("early story")["end"], 99.0, delta=0.5)

    def test_whole_way_a_shot_of_its_own_before_the_music_ends(self):
        self.assertLess(self.whole_way("own shot")["end"], 101.5)

    def test_whole_way_equal_pictures_after_a_scene_are_not_followed(self):
        self.assertAlmostEqual(self.whole_way("common again")["end"], 100.0, delta=0.3)

    def test_whole_way_a_black_gap_later_in_the_story_is_not_the_end(self):
        self.assertAlmostEqual(self.whole_way("late black")["end"], 100.0, delta=0.3)

    def test_thin_shapes_slightly_apart_are_the_same_opening(self):
        a = np.zeros((4, shared.H, shared.W), np.uint8)
        for k in range(0, shared.W, 8):
            a[:, :, k:k + 3] = 200
        b = np.roll(a, 1, axis=2)
        self.assertFalse(shared.alike(a, b).any())
        self.assertGreater(np.corrcoef(shared.soften(a)[0].ravel(), shared.soften(b)[0].ravel())[0, 1],
                           np.corrcoef(a[0].ravel(), b[0].ravel())[0, 1])

    def test_neighbours_that_disagree_give_no_answer(self):
        self.assertIsNone(shared.agreed([10.0, 20.0], 2))
        self.assertEqual(shared.agreed([10.0, 10.4, 30.0], 3), 10.4)

    def test_unknown_start_is_not_an_answer(self):
        self.assertIsNone(shared.first_equal(np.ones(100, bool)))
        self.assertIsNone(shared.first_equal(np.zeros(100, bool)))


class Opening(unittest.TestCase):
    def test_a_chance_likeness_before_the_opening_is_not_part_of_it(self):
        rnd = np.random.default_rng(5)
        a, b = (rnd.integers(0, 1 << 32, 2000, dtype=np.uint32) for _ in range(2))
        b[700:1000] = a[500:800]
        b[685:688] = a[485:488]                 # two seconds earlier, inside the story
        self.assertLess(intro.compare(a, b)[0][0][0], 490)      # the loose comparison still swallows it
        self.assertEqual(intro.exact_runs(a, b), [(500, 800)])

    def edge(self, kind, *parts):
        """parts: (frames, brightness). The shared sound starts or ends at second 100."""
        clip = np.concatenate([np.full((n, refine.H, refine.W), v, np.int16) for n, v in parts])
        with mock.patch.multiple(refine, frames=mock.Mock(return_value=clip), lettered=mock.Mock(return_value=clip.max(axis=(1, 2)) >= refine.LETTERING)):
            return refine.opening_edge("x.mkv", 100.0, kind, 2600.0)

    def test_black_gap_belongs_to_the_opening(self):
        self.assertEqual(self.edge("start", (48, 120), (36, 0), (36, 60)), (97.0, "black"))
        self.assertEqual(self.edge("end", (36, 60), (36, 0), (72, 120)), (103.0, "black"))

    def test_dark_scene_next_to_the_opening_is_story(self):
        self.assertEqual(self.edge("start", (48, 25), (36, 3), (36, 60)), (97.0, "black"))
        self.assertEqual(self.edge("end", (36, 60), (36, 3), (72, 25)), (103.0, "black"))

    def test_cut_next_to_the_sound(self):
        self.assertEqual(self.edge("start", (78, 120), (42, 60)), (99.5, "cut"))

    def test_cut_inside_the_story_is_left_alone(self):
        self.assertEqual(self.edge("start", (48, 120), (72, 60)), (100.0, "audio"))

    def test_opening_at_the_very_start(self):
        self.assertEqual(refine.opening_edge("x.mkv", 1.3, "start", 2600.0), (0.0, "file start"))


class Memory(unittest.TestCase):
    """What is remembered and what is asked again."""

    def analyze(self, folder, problem):
        video = os.path.join(folder, "x.mkv")
        open(video, "w").close()
        with mock.patch.multiple(skipmark, CACHE=os.path.join(folder, "cache"), duration_of=lambda p: 2600.0, neighbours=lambda p, trouble=None: ["n.mkv"],
                                 head=mock.Mock(side_effect=problem), find_credits=lambda p, d: {"start": 2500.0, "end": 2600.0}):
            got = skipmark.analyze(video)
        return got, os.path.isdir(os.path.join(folder, "cache"))

    def test_no_sound_track_is_final(self):
        with tempfile.TemporaryDirectory() as d:
            got, kept = self.analyze(d, intro.NoSound("no sound track"))
            self.assertEqual((got["intro"], got["credits"]["start"], kept), (None, 2500.0, True))

    def test_a_passing_failure_is_not_remembered(self):
        with tempfile.TemporaryDirectory() as d:
            got, kept = self.analyze(d, RuntimeError("no audio fingerprint: ffmpeg exit code 1"))
            self.assertEqual((got["intro"], got["credits"]["start"], kept), (None, 2500.0, False))
            self.assertNotIn("failed", got)                            # one neighbour is too few for an opening, so none was lost

    def test_half_an_answer_is_told_apart_from_no_marker(self):
        opening = {"start": 1.0, "end": 60.0, "confidence": "high", "method": "m"}
        for problem, failed, kept in (("reading the video took too long", ["credits"], False), ("Invalid data found", None, True)):
            with tempfile.TemporaryDirectory() as d:
                video = os.path.join(d, "x.mkv")
                open(video, "w").close()
                with mock.patch.multiple(skipmark, CACHE=os.path.join(d, "cache"), duration_of=lambda p: 2600.0, neighbours=lambda p, trouble=None: ["n.mkv"],
                                         head=lambda p, n: np.zeros(5, np.uint32), find_opening=lambda *a: opening,
                                         find_credits=mock.Mock(side_effect=RuntimeError(problem))):
                    got = skipmark.analyze(video)
                self.assertEqual((got["intro"], got["credits"], got.get("failed"), os.path.isdir(os.path.join(d, "cache"))), (opening, None, failed, kept))

    def test_one_neighbour_that_cannot_be_read_now(self):
        def ask(bad, problem="reading took too long", opening=None, folder=None, names=("a.mkv", "b.mkv", "c.mkv")):
            def head(path, n):
                if os.path.basename(path) == bad:
                    raise RuntimeError(problem)
                return np.zeros(5, np.uint32)

            def near(path, trouble=None):
                if folder and trouble is not None:
                    trouble.append(folder)
                return [] if folder else list(names)
            with tempfile.TemporaryDirectory() as d:
                video = os.path.join(d, "x.mkv")
                open(video, "w").close()
                with mock.patch.multiple(skipmark, CACHE=os.path.join(d, "cache"), duration_of=lambda p: 2600.0, neighbours=near, head=head,
                                         find_opening=lambda *a: opening, find_credits=lambda p, n: {"start": 2500.0, "end": 2600.0}):
                    return skipmark.analyze(video).get("failed")
        self.assertEqual(ask("c.mkv"), ["intro"])                  # two are left, but the lost one may be the one that has the opening
        self.assertIsNone(ask("c.mkv", opening={"start": 1.0, "end": 60.0}))
        self.assertIsNone(ask("c.mkv", problem="Invalid data found"))
        self.assertIsNone(ask(None))
        self.assertIsNone(ask("a.mkv", names=("a.mkv",)))          # one neighbour is too few for an opening anyway
        self.assertEqual(ask(None, folder="the folder could not be read"), ["intro"])

    def test_the_server_does_not_pass_on_half_an_answer(self):
        with tempfile.TemporaryDirectory() as d:
            video = os.path.join(d, "x.mkv")
            open(video, "w").close()
            body = server.json.dumps({"path": video}).encode()
            for failed, code in ((["credits"], 500), (None, 200)):
                found = {"intro": None, "credits": None, "notes": ["busy"], **({"failed": failed} if failed else {})}
                h, sent = server.Handler.__new__(server.Handler), []
                h.path, h.headers, h.rfile = "/analyze", {"Content-Length": str(len(body))}, mock.Mock(read=lambda n: body)
                h.allowed, h.reply = lambda: True, lambda c, b, *a: sent.append(c)
                with mock.patch.object(server, "analyze", return_value=found), mock.patch.object(server, "folders", lambda: []), \
                        mock.patch.object(server.sys, "stderr", mock.Mock()), mock.patch.multiple(server.Handler, last=None, done=0, refused={}):
                    h.do_POST()
                    h.do_POST()                            # a fault that stays does not hold back the rest for ever
                self.assertEqual(sent, [code, 200])

    def test_a_file_replaced_while_it_is_read_gives_no_times(self):
        def swap(path, *a):
            with open(path, "w") as h:
                h.write("another file")
            return {"start": 2500.0, "end": 2600.0}
        fine = {"duration_of": lambda p: 2600.0}
        for work in ({"find_credits": swap, **fine}, {"find_credits": lambda p, d: swap(p) and 1 / 0, **fine},
                     {"find_credits": lambda p, d: os.remove(p) or {"start": 1.0, "end": 2.0}, **fine}, {"duration_of": lambda p: swap(p) and 1 / 0}):
            with tempfile.TemporaryDirectory() as d:
                video = os.path.join(d, "x.mkv")
                open(video, "w").close()
                body, sent = server.json.dumps({"path": video}).encode(), []
                h = server.Handler.__new__(server.Handler)
                h.path, h.headers, h.rfile = "/analyze", {"Content-Length": str(len(body))}, mock.Mock(read=lambda n: body)
                h.allowed, h.reply = lambda: True, lambda c, b, *a: sent.append((c, b))
                with mock.patch.multiple(skipmark, CACHE=os.path.join(d, "cache"), **work), \
                        mock.patch.object(server, "folders", lambda: []), mock.patch.object(server.sys, "stderr", mock.Mock()):
                    h.do_POST()
                self.assertEqual([c for c, _ in sent], [500])
                self.assertIn("replaced", sent[0][1]["error"])
                self.assertFalse(os.path.isdir(os.path.join(d, "cache")))

    def test_the_sound_of_a_replaced_file_is_heard_again(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.object(intro, "CACHE", os.path.join(d, "cache")):
            video, sound = os.path.join(d, "x.mkv"), [1]
            open(video, "w").close()

            def listen(*a):
                return mock.Mock(returncode=0, stdout=np.array(sound, "<u4").tobytes(), stderr=b"")
            with mock.patch.object(intro, "_listen", side_effect=listen) as heard:
                second = 1_700_000_000 * 10**9
                os.utime(video, ns=(second, second))
                self.assertEqual([intro.fingerprint(video, 60)[0], intro.fingerprint(video, 60)[0], heard.call_count], [1, 1, 1])
                sound[0] = 2                                       # same size, same second
                os.utime(video, ns=(second + 10**8, second + 10**8))
                self.assertEqual(intro.fingerprint(video, 60)[0], 2)
                kept = os.listdir(intro.CACHE)
                os.utime(video, ns=(second + 2 * 10**8, second + 2 * 10**8))
                heard.side_effect = lambda *a: (os.utime(video, ns=(second + 3 * 10**8, second + 3 * 10**8)), listen())[1]
                intro.fingerprint(video, 60)                       # replaced while it is heard: not remembered, nothing left behind
                self.assertEqual(os.listdir(intro.CACHE), kept)

    def test_changed_neighbour_asks_for_a_new_answer(self):
        with tempfile.TemporaryDirectory() as d:
            me, other = os.path.join(d, "1.mkv"), os.path.join(d, "2.mkv")
            for f in (me, other):
                open(f, "w").close()
            before = skipmark.cache_file(me, [other])
            with open(other, "w") as f:
                f.write("the download is complete now")
            self.assertNotEqual(before, skipmark.cache_file(me, [other]))

    def test_no_chromaprint_keeps_credits_and_separates_cache(self):
        with tempfile.TemporaryDirectory() as d:
            video = os.path.join(d, "Show.S01E01.mkv")
            open(video, "w").close()
            calls = []

            def listen(*a):
                calls.append(a)
                return mock.Mock(returncode=1, stdout=b"", stderr=b"Requested output format 'chromaprint' is not a suitable output format")
            with mock.patch.object(intro, "CACHE", os.path.join(d, "cache")), mock.patch.object(intro, "_listen", listen), \
                    mock.patch.object(intro.time, "sleep") as slept:
                with self.assertRaises(intro.NoChromaprint):
                    intro.fingerprint(video, 60)
                self.assertEqual((len(calls), slept.call_count), (1, 0))
            head_calls = []

            def bad_head(p, dur):
                head_calls.append(p)
                raise intro.NoChromaprint("this ffmpeg was built without chromaprint")
            with mock.patch.multiple(skipmark, CACHE=os.path.join(d, "cache"), duration_of=lambda p: 2600.0,
                                     neighbours=lambda p, trouble=None: ["a.mkv", "b.mkv", "c.mkv"], head=bad_head,
                                     find_title=lambda *a: None, find_credits=lambda p, dur: {"start": 2500.0, "end": 2600.0}):
                got = skipmark.analyze(video)
            self.assertEqual((got["intro"], got["credits"]["start"], got.get("failed"), len(head_calls)), (None, 2500.0, None, 1))
            self.assertNotEqual(skipmark.cache_file(video, [], audio=True), skipmark.cache_file(video, [], audio=False))
            # If the file is replaced mid-analysis when NoChromaprint fires, the stale result must NOT be cached.
            cache2 = os.path.join(d, "cache2")

            def replace_on_credits(p, dur):
                with open(p, "w") as h:
                    h.write("replaced")
                return {"start": 2500.0, "end": 2600.0}
            with mock.patch.multiple(skipmark, CACHE=cache2, duration_of=lambda p: 2600.0,
                                     neighbours=lambda p, trouble=None: ["a.mkv", "b.mkv"], head=bad_head,
                                     find_title=lambda *a: None, find_credits=replace_on_credits):
                with self.assertRaises(skipmark.Replaced):
                    skipmark.analyze(video)
            self.assertFalse(os.path.isdir(cache2))

    def test_server_no_chromaprint_keeps_intros_and_disables_audio(self):
        with tempfile.TemporaryDirectory() as d:
            video = os.path.join(d, "x.mkv")
            open(video, "w").close()
            for req, want_args in (({"path": video, "intros": True, "credits": True}, (True, True, False)),
                                   ({"path": video, "intros": True, "credits": False}, (True, False, False))):
                body = server.json.dumps(req).encode()
                h, sent, seen = server.Handler.__new__(server.Handler), [], []
                h.path, h.headers, h.rfile = "/analyze", {"Content-Length": str(len(body))}, mock.Mock(read=lambda n: body)
                h.allowed, h.reply = lambda *a: True, lambda c, b, *a: sent.append(c)

                def fake_analyze(path, force, refine=False, intros=True, credits=True, audio=True):
                    seen.append((intros, credits, audio))
                    return {"intro": None, "credits": {"start": 2500.0, "end": 2600.0} if credits else None, "notes": []}
                with mock.patch.object(server, "analyze", fake_analyze), mock.patch.object(server, "folders", lambda: []), \
                        mock.patch.object(server.sys, "stderr", mock.Mock()), \
                        mock.patch.multiple(server.Handler, problem="no chromaprint", last=None, done=0, refused={}):
                    h.do_POST()
                self.assertEqual(sent, [200])
                self.assertEqual(seen, [want_args])


    def test_server_goes_past_the_card_only_when_asked(self):
        with tempfile.TemporaryDirectory() as d:
            video = os.path.join(d, "x.mkv")
            open(video, "w").close()
            for more, want in (({}, 100.0), ({"skip_card": False}, 100.0), ({"skip_card": True}, 120.0)):
                body = server.json.dumps({"path": video, **more}).encode()
                h, sent = server.Handler.__new__(server.Handler), []
                h.path, h.headers, h.rfile = "/analyze", {"Content-Length": str(len(body))}, mock.Mock(read=lambda n: body)
                h.allowed, h.reply = lambda *a: True, lambda c, b, *a: sent.append((c, b["intro"]["end"]))
                answer = {"intro": {"start": 60.0, "end": 100.0, "card_end": 120.0}, "credits": None, "notes": []}
                with mock.patch.object(server, "analyze", lambda *a, **k: answer), mock.patch.object(server, "folders", lambda: []), \
                        mock.patch.multiple(server.Handler, problem=None, last=None, done=0, refused={}):
                    h.do_POST()
                self.assertEqual(sent, [(200, want)], more)


class EngineControl(unittest.TestCase):
    def test_another_program_on_the_port_is_not_an_engine(self):
        for body in ('{"status": "up"}', "[1]", "<html>"):
            answer = mock.MagicMock()
            answer.__enter__.return_value.read.return_value = body.encode()
            with mock.patch.object(server, "_open", return_value=answer):
                self.assertIsNone(server.running(1), body)
        with mock.patch.object(server, "_open", side_effect=server.http.client.BadStatusLine("SSH-2.0")):
            self.assertIsNone(server.running(1))
        self.assertEqual(set(server.PROBLEMS), set(server.PROBLEMS_AR))

    def test_stop_refuses_docker_host_and_allows_localhost(self):
        for host, want in (("host.docker.internal:8765", 403), ("127.0.0.1:8765", 200)):
            h, sent = server.Handler.__new__(server.Handler), []
            h.path, h.headers = "/stop", {"Host": host}
            h.reply = lambda c, b, *a: sent.append(c)
            with mock.patch.object(server.threading, "Timer") as timer:
                h.do_POST()
            self.assertEqual(sent, [want], host)
            self.assertEqual(timer.call_count, 1 if want == 200 else 0)

    def test_loopback_opener_has_no_proxy_handler(self):
        self.assertFalse(any(isinstance(h, server.urllib.request.ProxyHandler) for h in server._LOCAL.handlers))

    def test_log_rotates_past_limit(self):
        with tempfile.TemporaryDirectory() as d:
            p = os.path.join(d, "engine.log")
            with mock.patch.object(server, "LOG_LIMIT", 16):
                log = server._Log(p)
                try:
                    log.write("a" * 20)
                    log.write("b" * 5)
                    log.flush()
                finally:
                    log.f.close()
            with open(p, encoding="utf-8") as f:
                self.assertEqual(f.read(), "b" * 5)
            # truncate=False must never rotate/wipe a log file already above LOG_LIMIT
            with open(p, "w", encoding="utf-8") as f:
                f.write("x" * 24)
            with mock.patch.object(server, "LOG_LIMIT", 16):
                log = server._Log(p, truncate=False)
                try:
                    log.write("y")
                    log.write("z")
                    log.flush()
                finally:
                    log.f.close()
            with open(p, encoding="utf-8") as f:
                self.assertEqual(f.read(), "x" * 24 + "yz")
            # A failed rotation open must leave the old stream open and usable
            with mock.patch.object(server, "LOG_LIMIT", 4):
                log = server._Log(p)
                try:
                    log.write("123456")
                    with mock.patch("builtins.open", side_effect=OSError("locked")):
                        log.write("789")
                    log.flush()
                finally:
                    log.f.close()
            with open(p, encoding="utf-8") as f:
                self.assertEqual(f.read(), "123456789")

    def test_clock(self):
        self.assertEqual([server.clock(x) for x in (5, 61.9, 3725)], ["0:05", "1:01", "1:02:05"])

    def test_status_page_shows_file_names_as_text(self):
        old = server.Handler.last
        try:
            server.Handler.last = ("<b>x</b>.mkv", None)
            page = server.Handler.__new__(server.Handler).status_page()
        finally:
            server.Handler.last = old
        self.assertNotIn("<b>x", page)
        self.assertIn("&lt;b&gt;x", page)

    def test_stop_leaves_an_engine_from_another_folder(self):
        real, kill = server.running, server.os.kill
        killed = []
        try:
            server.os.kill = lambda *a: killed.append(a)
            for answer in ({"pid": 1, "home": "/elsewhere"}, {"ok": True}):     # the second is an older engine without "home"
                server.running = lambda port, answer=answer: answer
                self.assertEqual(server.stop(1), 1)
        finally:
            server.running, server.os.kill = real, kill
        self.assertEqual(killed, [])


class Service(unittest.TestCase):
    def test_paths(self):
        maps = [("/media", "H:/series"), ("/films/", "G:/movie/")]
        self.assertEqual(server.local_path("/media/A/b.mkv", maps), "H:/series/A/b.mkv")
        self.assertEqual(server.local_path("/media2/A/b.mkv", maps), "/media2/A/b.mkv")
        self.assertEqual(server.local_path("/films/x.mkv", maps), "G:/movie/x.mkv")
        with self.assertRaises(argparse.ArgumentTypeError):
            server.mapping("/media")


class Model(unittest.TestCase):
    def fetch(self, *answers):
        """answers: what the servers give one after the other, an error or the content. Returns exit code, addresses asked, file content."""
        asked, left = [], iter(answers)

        def urlopen(url, timeout):
            asked.append(url)
            got = next(left)
            if isinstance(got, Exception):
                raise got
            return io.BytesIO(got)
        with tempfile.TemporaryDirectory() as d:
            path = os.path.join(d, "model.pb")
            with mock.patch.multiple(get_model, MODEL=path, SHA256=hashlib.sha256(b"right").hexdigest()), \
                    mock.patch.object(get_model.urllib.request, "urlopen", urlopen), mock.patch.object(get_model.time, "sleep"), \
                    contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                code = get_model.main()
            content = None
            if os.path.isfile(path):
                with open(path, "rb") as f:
                    content = f.read()
            return code, asked, content

    def test_a_busy_or_wrong_server_gives_way_to_the_other(self):
        one, two = get_model.URLS
        self.assertEqual(self.fetch(b"right"), (0, [one], b"right"))
        self.assertEqual(self.fetch(OSError("503"), b"right"), (0, [one, two], b"right"))
        self.assertEqual(self.fetch(b"wrong", b"right"), (0, [one, two], b"right"))
        self.assertEqual(self.fetch(*[OSError("503")] * 6, b"right"), (0, [one, two] * 3 + [one], b"right"))
        self.assertEqual(self.fetch(*[OSError("503")] * 8), (1, [one, two] * 4, None))
        self.assertEqual(self.fetch(*[b"wrong"] * 8), (1, [one, two] * 4, None))

    def test_setup_uses_the_same_servers_and_fingerprint(self):
        with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "installer", "skipmark.iss"), encoding="utf-8-sig") as f:
            script = f.read()
        for value in (*get_model.URLS, get_model.SHA256):
            self.assertIn('"%s"' % value, script)


class Edl(unittest.TestCase):
    def test_writes_once(self):
        with tempfile.TemporaryDirectory() as d:
            r = {"file": os.path.join(d, "x.mkv"), "intro": {"start": 1.0, "end": 60.5}, "credits": {"start": 2400.0, "end": 2500.0}}
            out = skipmark.write_edl(r)
            with open(out) as f:
                self.assertEqual(f.read(), "1.000\t60.500\t3\n2400.000\t2500.000\t3\n")
            self.assertIsNone(skipmark.write_edl(r))


class ClosingMontage(unittest.TestCase):
    def scene(self, n, seed=5):
        return np.random.default_rng(seed).integers(40, 200, (n, 36, 64)).astype(np.uint8)

    def pictures(self, n, stay=30, melt=0):
        """n pictures of `stay` frames each; the last `melt` frames of each one fade into the next."""
        pics, out = self.scene(n, 9).astype(float), []
        for k in range(n):
            fade = melt if k < n - 1 else 0
            out += [pics[k]] * (stay - fade) + [pics[k] + (pics[k + 1] - pics[k]) * j / (fade + 1) for j in range(1, fade + 1)]
        return np.stack(out).astype(np.uint8)

    def test_a_row_of_frozen_pictures(self):
        (first, last), = slides.rows_of(np.concatenate([self.scene(100), self.pictures(8), self.scene(100, 6)]))["frozen"]
        self.assertAlmostEqual(first, 100, delta=5)
        self.assertAlmostEqual(last, 340, delta=5)

    def test_a_quiet_last_shot_before_the_frozen_pictures_is_story(self):
        for stay in (20, 40, 46):
            shot = np.repeat(self.scene(1, 77), stay, axis=0)
            (first, _), = slides.rows_of(np.concatenate([self.scene(100), shot, self.pictures(8), self.scene(100, 6)]))["frozen"]
            self.assertAlmostEqual(first, 100 + stay, delta=5)

    def test_two_quiet_shots_before_a_few_pictures(self):
        shots = [np.repeat(self.scene(1, 70 + k), stay, axis=0) for k, stay in enumerate((35, 42))]
        rows = slides.rows_of(np.concatenate([self.scene(100), *shots, self.pictures(3, stay=26), self.scene(100, 6)]))["frozen"]
        self.assertTrue(all(first >= 172 for first, _ in rows), rows)          # both are story

    def test_the_first_melting_picture_counts_for_the_overlap(self):
        a = np.zeros((300, 36, 64), np.uint8)
        a[:] = self.scene(1, 5)[0]
        with mock.patch.multiple(slides, dissolve_rows=lambda x, near: [(120, 150, 180, 210, 240)], first_picture=lambda x, near, dark, p: 90,
                                 frozen_rows=lambda near, spread: [(20, 110)]):
            self.assertEqual(slides.rows_of(a)["frozen"], [])

    def test_pictures_that_melt_begin_with_the_first_one(self):
        (first, _), = slides.rows_of(np.concatenate([self.scene(100), self.pictures(7, melt=9), self.scene(100, 6)]))["dissolve"]
        self.assertAlmostEqual(first, 100, delta=5)

    def test_the_black_gap_before_the_pictures_belongs_to_them(self):
        black = np.zeros((10, 36, 64), np.uint8)
        (first, _), = slides.rows_of(np.concatenate([self.scene(100), black, self.pictures(7, melt=9)]))["dissolve"]
        self.assertAlmostEqual(first, 100, delta=2)

    def test_names_on_plain_cards_are_no_montage(self):
        rnd, cards = np.random.default_rng(4), np.zeros((8, 36, 64), np.uint8)
        cards[rnd.random(cards.shape) < 0.1] = 200
        self.assertEqual(slides.rows_of(np.repeat(cards, 30, axis=0)), {"frozen": [], "dissolve": []})

    def test_story_and_a_few_held_shots_are_no_montage(self):
        for a in (self.scene(400), np.concatenate([self.scene(100), self.pictures(3), self.scene(100, 6)]), self.scene(5)):
            self.assertEqual(slides.rows_of(a), {"frozen": [], "dissolve": []})

    def test_soft_shots_in_a_story_are_no_montage(self):
        def row(stays, moves=0.0):
            """near and x as rows_of() makes them, with soft changes after each stay and `moves` between them."""
            pics = self.scene(len(stays) + 1, 9).reshape(len(stays) + 1, -1).astype(np.float32)
            out = [pics[0]] * 30
            for k, n in enumerate(stays):
                out += [pics[k] + (pics[k + 1] - pics[k]) * j / 10 for j in range(1, 10)] + [pics[k + 1]] * (n - 9)
            x = np.stack(out + [pics[-1]] * 20)
            x -= x.mean(1, keepdims=True)
            x /= x.std(1)[:, None]
            return slides.dissolve_rows(x, np.maximum(slides.unlike(x, 4), moves))
        self.assertEqual(len(row([30] * 7)), 1)
        self.assertEqual(row([30] * 7, moves=0.1), [])                  # the shots move
        self.assertEqual(row([18, 44, 18, 44, 18, 44, 18]), [])         # no even pace
        self.assertEqual(row([30] * 4), [])                             # too few

    def ask(self, others, before=None, own=(900.0, 930.0)):
        """others: what each neighbour has near its end: a kind, None, or an error."""
        def late(path):
            found = "frozen" if path == "me" else others[int(path)]
            if isinstance(found, Exception):
                raise found
            return {kind: [own] if kind == found else [] for kind in ("frozen", "dissolve")}
        with mock.patch.object(slides, "late_rows", late):
            return slides.montage("me", 1000.0, [str(k) for k in range(len(others))], before)

    def test_the_neighbours_must_have_one_too(self):
        row = (900.0, 930.0)
        self.assertEqual(self.ask(["frozen", None, "frozen", None]), row)
        self.assertEqual(self.ask([RuntimeError("damaged"), "frozen", "frozen"]), row)
        for others in (["frozen"], ["frozen", None, None, None], ["dissolve"] * 4, []):
            self.assertIsNone(self.ask(others), others)

    def test_only_a_montage_before_the_credits_counts(self):
        self.assertEqual(self.ask(["frozen"] * 4, 960.0), (900.0, 930.0))
        for before in (900.5, 850.0, 700.0):
            self.assertIsNone(self.ask(["frozen"] * 4, before), before)

    def test_a_scene_between_the_montage_and_the_credits_is_not_skipped(self):
        def answer(got, scene=False):
            with mock.patch.multiple(credits, titled_credits=lambda *a: got, montage=lambda *a: (900.0, 930.0), scene_between=lambda *a: scene):
                found = credits.refined_credits("x.mkv", 1000.0, [])
                return found["start"], found["end"]
        self.assertEqual(answer(None), (900.0, 930.0))
        self.assertEqual(answer({"start": 970.0, "end": 1000.0, "plex_style": None}), (900.0, 930.0))
        self.assertEqual(answer({"start": 932.0, "end": 1000.0, "plex_style": None}), (900.0, 1000.0))
        self.assertEqual(answer({"start": 933.0, "end": 1000.0, "plex_style": None}, scene=True), (900.0, 930.0))      # a last shot in the gap
        for start in (920.0, 930.0):                       # names that begin inside the row: there is no gap to look at
            self.assertEqual(answer({"start": start, "end": 1000.0, "plex_style": None}, scene=True), (900.0, 1000.0))

    def test_a_last_shot_between_the_pictures_and_the_names(self):
        still, black = np.repeat(self.scene(1), 15, axis=0), np.zeros((15, 36, 64), np.uint8)
        noise = np.clip(np.random.default_rng(5).normal(16, 3, (24, 36, 64)), 0, 255).astype(np.uint8)
        for parts, want in (((still, black), False), ((still,), False), ((black,), False), ((still, self.scene(25, 7)), True),
                            ((still, np.repeat(self.scene(1, 7), 20, axis=0)), True), ((black[:0],), True), ((noise,), False),
                            ((still, np.repeat(self.scene(1, 7), 5, axis=0)), True), ((np.repeat(self.scene(5, 8), 4, axis=0),), True)):
            with mock.patch.object(slides, "grab", lambda *a: np.concatenate(parts)):
                self.assertEqual(slides.scene_between("x.mkv", 930.0, 933.0), want)

    def test_a_night_scene_before_the_pictures_is_story(self):
        night = np.full((120, 36, 64), 2, np.uint8)
        for k, f in enumerate(night):                      # somebody walks through a dark room
            f[12:24, k % 50:k % 50 + 10] = 24
        black = np.zeros((10, 36, 64), np.uint8)
        (first, _), = slides.rows_of(np.concatenate([self.scene(100), night, black, self.pictures(7, melt=9)]))["dissolve"]
        self.assertGreaterEqual(first, 218)

    def test_a_last_shot_that_melts_into_the_first_picture_is_story(self):
        for seed in range(4):
            back, walk = self.scene(1, 30 + seed)[0], []
            for k in range(40):                            # somebody walks through a bright room
                f = back.copy()
                f[12:24, 5 + k:15 + k] = 0
                walk.append(f)
            pics, row = [walk[-1], *self.scene(8, 40 + seed)], []
            for p, q in zip(pics, pics[1:]):
                p, q = p.astype(np.float32), q.astype(np.float32)
                row += [p + (q - p) * j / 8 for j in range(1, 8)] + [q] * 23
            found = slides.rows_of(np.concatenate([self.scene(60, 3), np.stack(walk), np.stack(row).astype(np.uint8)]))["dissolve"]
            self.assertEqual(len(found), 1, seed)
            self.assertGreaterEqual(found[0][0], 95, seed)

    def test_walking_in_and_standing_still(self):
        self.assertTrue(slides.story_shot([0.1] * 7 + [0.0] * 25))
        self.assertFalse(slides.story_shot([0.4] * 4 + [0.0] * 30))        # a closing picture that opens with a flash
        self.assertFalse(slides.story_shot([]))

    def test_the_first_picture_is_as_long_in_most_neighbours(self):
        def ask(own, others, before=None, black=1.0):
            """own, others: seconds the first picture stays; it is there at 900. None: no row."""
            def late(path):
                stays = own if path == "me" else others[int(path)]
                return {"frozen": [], "dissolve": [] if stays is None else [(900.0 - black, 930.0, 900.0, 900.0 + stays)]}
            with mock.patch.object(slides, "late_rows", late):
                return slides.montage("me", 1000.0, [str(k) for k in range(len(others))], before)
        self.assertEqual(ask(4.5, [None, 4.2, None, 4.9]), (899.0, 930.0))
        self.assertEqual(ask(3.3, [4.4, 3.5, 3.4, 4.2, None, 3.0]), (899.0, 930.0))     # three of five
        self.assertIsNone(ask(3.3, [4.4, 4.5, 3.4, 4.2, None, 3.0]))           # two of five can be chance
        self.assertIsNone(ask(4.0, [2.5, 6.0, 5.1, 2.9]))                      # another length everywhere: a last shot of the story
        self.assertIsNone(ask(4.0, [2.5, 6.0, 4.3, 2.9]))
        self.assertIsNone(ask(0.0, [0.0] * 4))                                 # no first picture was seen at all
        self.assertIsNone(ask(4.3, [6.3, 5.7, 0.0, None, 4.1, 4.0, 4.1]))      # only the far ones say so
        self.assertIsNone(ask(4.0, [4.0, None, None, None]))
        self.assertEqual(ask(4.0, [4.0] * 4, black=0.0), (904.0, 930.0))       # after a cut it can be a still last shot
        self.assertIsNone(ask(4.0, [4.0] * 4, black=0.0, before=904.5))        # the credits found so far start there anyway

    def test_melting_pictures_are_not_taken_for_frozen_ones(self):
        a = np.zeros((300, 36, 64), np.uint8)
        a[:] = self.scene(1, 5)[0]
        for runs, want in (([(60, 90, 120, 150, 180)], [(200, 290)]), ([], [(20, 100), (200, 290)])):
            with mock.patch.multiple(slides, dissolve_rows=lambda x, near: runs, frozen_rows=lambda near, spread: [(20, 100), (200, 290)],
                                     first_picture=lambda x, near, dark, p: p):
                self.assertEqual(slides.rows_of(a)["frozen"], want)

    def test_a_closing_picture_opens_at_once(self):
        def ready(frames):
            x = np.stack(frames).reshape(len(frames), -1).astype(np.float32)
            x -= x.mean(1, keepdims=True)
            return x / np.maximum(x.std(1), 1.0)[:, None]
        p, q = self.scene(2, 21).astype(np.float32)
        light, dark = np.zeros(40, bool), np.zeros(40, bool)
        dark[12:20] = True
        cut = ready([p] * 20 + [q] * 20)
        slow = ready([p] * 12 + [p + (q - p) * j / 16 for j in range(1, 17)] + [q] * 12)
        self.assertTrue(slides.opens_at_once(cut, light, 20))
        self.assertFalse(slides.opens_at_once(slow, light, 20))
        self.assertTrue(slides.opens_at_once(slow, dark, 20))                  # it comes out of black

    def test_somebody_who_walks_in_the_dark_is_story(self):
        def shot(noise, walks=True):
            rnd, out = np.random.default_rng(8), []
            for k in range(60):
                f = np.full((36, 64), 8.0)
                f[12:23, 5 + (k * 3 // 4 if walks else 0) % 50:9 + (k * 3 // 4 if walks else 0) % 50] = 0 if walks else 8
                f = f + rnd.normal(0, noise, f.shape)
                f[:4] = f[-4:] = 0
                out.append(np.clip(f, 0, 255).astype(np.uint8))
            return np.stack(out)
        for gap in (0, 8):                                 # he can be as dark as the room: at most the last moment is taken for black
            (first, _), = slides.rows_of(np.concatenate([self.scene(100), shot(1), np.zeros((gap, 36, 64), np.uint8), self.pictures(7, melt=9)]))["dissolve"]
            self.assertGreaterEqual(first, 160 + gap - 18)
        for seed in range(6):                              # pictures of two seconds: the first one opens close to the first soft change
            pics, row = self.scene(8, 20 + seed).astype(np.float32), []
            for k in range(7):
                row += [pics[k]] * 13 + [pics[k] + (pics[k + 1] - pics[k]) * j / 8 for j in range(1, 8)]
            found = slides.rows_of(np.concatenate([self.scene(100), shot(1), np.stack(row).astype(np.uint8)]))["dissolve"]
            self.assertEqual(len(found), 1, seed)
            self.assertGreaterEqual(found[0][0], 160 - 18, seed)
        self.assertGreater(slides.black_frames(shot(1, walks=False)).mean(), 0.9)

    def test_a_dark_figure_or_a_small_light_is_no_black(self):
        for level, spot, size in ((18, 0, 12), (18, 0, 4), (2, 24, 5)):
            f = np.full((36, 64), level, np.uint8)
            self.assertTrue(slides.black_frames(f[None]).all())
            f[10:10 + size, 20:20 + size] = spot
            self.assertFalse(slides.black_frames(f[None]).any(), (level, spot))
        noise = np.clip(np.random.default_rng(6).normal(16, 3, (40, 36, 64)), 0, 255).astype(np.uint8)
        self.assertGreater(slides.black_frames(noise).mean(), 0.9)
        self.assertEqual(slides.quick_cuts(noise), [])
        noise[:, :4] = noise[:, -4:] = 0                   # black bars around it
        self.assertGreater(slides.black_frames(noise).mean(), 0.9)
        raised = np.full((5, 36, 64), 7, np.uint8)
        raised[:, -2:] = 0                                 # one bar, below the picture only
        self.assertTrue(slides.black_frames(raised).all())


class ExtraSteps(unittest.TestCase):
    """Steps that only improve an answer must not cost the answer, and need proof of their own."""
    GOT = {"start": 950.0, "end": 1000.0, "method": "picture", "plex_style": 950.0}

    def refined(self, **broken):
        errors, calls = [], []

        def fail(*a):
            calls.append(a)
            raise RuntimeError("reading failed")
        parts = {"late_rows": lambda p: {}, "montage": lambda *a: None, "behind_the_scenes": lambda *a: None}
        with mock.patch.multiple(credits, titled_credits=lambda *a: self.GOT, **{**parts, **{name: fail for name in broken}}):
            got = credits.refined_credits("x.mkv", 1000.0, [], films=["a", "b"], report=errors.append)
        return got, len(errors), len(calls)

    def test_a_reading_that_fails_keeps_the_credits(self):
        for name in ("late_rows", "montage", "behind_the_scenes"):
            self.assertEqual(self.refined(**{name: True}), (self.GOT, 1, 1), name)       # said once, and not tried again

    def test_broken_neighbour_in_closing_picture_keeps_credits(self):
        class T:
            data = dict.fromkeys(range(980, 1000))

            def __init__(self, *a):
                pass

            def fetch(self, lo, hi):
                pass

            def at(self, t):
                return (credits.CARD + 10, 0.2, 0.0) if t >= 930 else (0, 0.9, 0.0)
        errors = []
        with mock.patch.multiple(credits, detect=lambda p, d: {"segments": [(930.0, 1000.0)]}, logo_mask=mock.Mock(), Tape=T,
                                 snap=lambda p, t, k, d: (t, "audio"), walk_back=lambda p, t: t,
                                 closing_picture=mock.Mock(side_effect=RuntimeError("neighbour unreadable"))):
            got = credits.titled_credits("x.mkv", 1000.0, [], me=(800, None), near=[("a", 800, None), ("b", 800, None)], report=errors.append)
        self.assertEqual((got["start"], got["end"], len(errors)), (930.0, 1000.0, 1))

    def test_shared_card_ending_on_black_runs_fade_in(self):
        others = [("n%d.mkv" % k, None) for k in range(3)]
        fade = mock.Mock(return_value=104.2)
        with mock.patch.multiple(skipmark, shared_sound=lambda *a: (60.0 - skipmark.LAG, 100.0 - skipmark.LAG, 3),
                                 opening_pairs=lambda *a, **k: [("n0.mkv", 0.0), ("n1.mkv", 0.0)],
                                 same_opening=lambda *a: ["n0.mkv", "n1.mkv"], opening_start=lambda *a: None,
                                 opening_last=lambda *a: None, shared_card=lambda *a, **k: (100.0, 105.0, False),
                                 opening_edge=lambda p, t, kind, d, exact=False, pairs=(): (t, "black" if exact else "cut"),
                                 fade_in=fade):
            got = skipmark.find_intro("x.mkv", 2600.0, [], others)
        self.assertEqual((got["end"], got["card_end"]), (100.0, 104.2))       # stops before the card, and knows where it is over
        fade.assert_called_once_with("x.mkv", 105.0)
        self.assertEqual(skipmark.past_card({"intro": got})["intro"]["end"], 104.2)
        self.assertEqual(got["end"], 100.0)                                   # the remembered answer stays as it is
        for plain in ({"intro": None}, {"intro": {"start": 1.0, "end": 60.0}}):
            self.assertEqual(skipmark.past_card(plain), plain)

    def cards(self, *answers, start=60.0, fade=lambda p, t: t):
        """find_intro() with titles from `start` to 100 and these answers of shared_card(), one after the other."""
        others = [("n%d.mkv" % k, None) for k in range(3)]
        with mock.patch.multiple(skipmark, shared_sound=lambda *a: (start - skipmark.LAG, 100.0 - skipmark.LAG, 3),
                                 opening_pairs=lambda *a, **k: [("n0.mkv", 0.0), ("n1.mkv", 0.0)],
                                 same_opening=lambda *a: ["n0.mkv", "n1.mkv"], opening_start=lambda *a: None, opening_last=lambda *a: None,
                                 shared_card=mock.Mock(side_effect=answers), fade_in=fade,
                                 opening_edge=lambda p, t, kind, d, exact=False, pairs=(): (t, "black" if exact else "cut")):
            got = skipmark.find_intro("x.mkv", 2600.0, [], others)
        return got["end"], got.get("card_end")

    def test_what_a_card_after_the_opening_can_do_to_its_end(self):
        self.assertEqual(self.cards((93.0, 105.0, False), start=85.0), (100.0, None))             # nearly nothing would be left of the opening
        self.assertEqual(self.cards((55.0, 105.0, False)), (100.0, None))
        self.assertEqual(self.cards((100.0, 105.0, False), fade=lambda p, t: 99.0), (100.0, 105.0))      # never over before it begins
        self.assertEqual(self.cards((99.0, 104.0, True), None), (104.0, None))                    # the last title of the opening
        self.assertEqual(self.cards((99.0, 104.0, True), (104.0, 120.0, False)), (104.0, 120.0))  # and a quotation behind it

    def test_nothing_to_read(self):
        empty = np.zeros((0, 36, 64), np.uint8)
        self.assertEqual((slides.quick_cuts(empty), refine.events(empty.astype(np.int16))), ([], ([], [])))
        self.assertEqual(slides.quick_cuts(np.zeros((400, 36, 64), np.uint8)), [])       # black does not change

    def test_music_of_the_opening_under_an_earlier_scene(self):
        n, at = int(300 / intro.STEP), [int(s / intro.STEP) for s in (50, 69, 76, 142)]
        whole, split = [(at[0], at[3])], [(at[0], at[1]), (at[2], at[3])]
        near = [("n%d" % k, whole if k < 2 else split) for k in range(7)]

        def start(begin, sharing, alone=()):
            """begin: the second from which the first `sharing` neighbours show the same picture."""
            def equal(path, pairs, lo, length, fps=shared.FPS, soft=False):
                at = lo + np.arange(int(length * fps)) / fps
                return [(at >= begin) & (int(f[1:]) < sharing) for f, _ in pairs]
            errors = []
            with mock.patch.multiple(skipmark, exact_runs=lambda a, b: b, opening_pairs=lambda *a, **k: [(f, 0.0) for f, _ in near],
                                     same_opening=lambda *a: list(alone), equal_frames=equal if sharing is not None else mock.Mock(side_effect=RuntimeError("busy"))):
                return round(skipmark.shared_sound("x.mkv", np.zeros(n), near, errors.append)[0]), len(errors)
        self.assertEqual(start(50, 2), (50, 0))
        self.assertEqual(start(70, 7), (76, 0))                   # the same only from the middle of the added part on
        self.assertEqual(start(0, 0), (76, 0))
        self.assertEqual(start(50, 1), (50, 0))                   # a version that only two episodes have
        near.reverse()                                            # and that neighbour is not among the closest
        self.assertEqual(start(50, 1), (50, 0))
        near.reverse()
        self.assertEqual(start(50, None), (76, 1))                # the picture cannot be read now

    def test_a_first_shot_cut_on_the_music_has_no_lettering(self):
        order = np.arange(credits.MAP_H * credits.MAP_W).reshape(credits.MAP_H, credits.MAP_W)
        text, none = order < credits.CARD + 5, order < 0
        elsewhere = [(order >= 100 * k) & (order < 100 * k + credits.CARD + 5) for k in range(7)]
        for maps, logo, want in (([text] * 7, none, True), ([none] * 7, none, False), ([text] * 7, text, False), (elsewhere, none, False)):
            with mock.patch.multiple(skipmark, text_map=lambda f: f, logo_mask=lambda p, d: logo), \
                    mock.patch.object(skipmark.media, "frames", lambda *a, **k: iter(maps)):
                self.assertEqual(skipmark.lettering("x.mkv", 96.0, 100.0, 3000.0), want)

    def test_a_first_scene_that_comes_up_slowly(self):
        def frames(path, start, length, fps, w, h, **k):          # half of the picture gets brighter from second 100 on
            for i in range(int(round(length * fps))):
                f = np.full((h, w), 3, np.uint8)
                f[:, w // 2:] += int(max(0.0, start + i / fps - 100) * 20)
                yield f
        with mock.patch.object(refine.media, "frames", frames):
            self.assertAlmostEqual(refine.fade_in("x.mkv", 101.2), 100.1, delta=0.15)
            self.assertEqual(refine.fade_in("x.mkv", 99.0), 99.0)

    def test_half_an_answer_makes_no_edl(self):
        for failed, want in ((["credits"], (1, 0)), (None, (0, 1))):
            r = {"file": "x.mkv", "intro": {"start": 1.0, "end": 60.0, "confidence": "high", "method": "m"}, "credits": None, "notes": ["busy"]}
            if failed:
                r["failed"] = failed
            with mock.patch.object(skipmark, "analyze", return_value=r), mock.patch.object(skipmark, "write_edl") as write, \
                    mock.patch.object(skipmark.sys, "argv", ["skipmark.py", "x.mkv", "--edl"]), \
                    mock.patch.object(skipmark.sys, "stdout", mock.Mock()), mock.patch.object(skipmark.sys, "stderr", mock.Mock()):
                self.assertEqual((skipmark.main(), write.call_count), want)

    def test_flicker_needs_more_than_one_weak_reading(self):
        def flickers(cells):
            maps = iter([np.arange(credits.MAP_H * credits.MAP_W).reshape(credits.MAP_H, credits.MAP_W) < c for c in cells])
            film = np.random.default_rng(2).integers(0, 255, (len(cells), 8, 8, 3)).astype(np.uint8)
            with mock.patch.object(credits, "text_map", lambda f: next(maps)), mock.patch.object(credits.media, "frames", lambda *a, **k: iter(film)):
                return credits.flickers("x.mkv", 100.0, 120.0, np.zeros((credits.MAP_H, credits.MAP_W), bool))
        self.assertTrue(flickers([40, 2, 50, 0] * 10))             # lights
        self.assertFalse(flickers([40, 41, 39, 40] * 10))          # names
        self.assertFalse(flickers([5] * 20 + [30, 6] + [5] * 18))  # faint names, clear once


class Logo(unittest.TestCase):
    def test_grow(self):
        m = np.zeros((credits.MAP_H, credits.MAP_W), bool)
        self.assertFalse(credits.grow(m, 3).any())
        m[10, 10] = True
        self.assertEqual(int(credits.grow(m, 3).sum()), 49)


if __name__ == "__main__":
    unittest.main()
