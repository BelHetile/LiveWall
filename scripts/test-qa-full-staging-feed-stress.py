#!/usr/bin/env python3
"""Independent bounded feeder oracles. No listener, socket, app or network."""
from __future__ import annotations

import importlib.util
import pathlib
import random
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor

ROOT = pathlib.Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("qa_feed_stress", ROOT / "qa-full-staging-feed.py")
assert SPEC and SPEC.loader
FEED = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(FEED)


class FakeClock:
    def __init__(self):
        self.time = 0.0

    def now(self):
        return self.time

    def sleep(self, duration):
        if not 0 < duration <= 0.1:
            raise AssertionError(f"unbounded simulated delay: {duration}")
        self.time += duration


class Writer:
    def __init__(self, clock):
        self.clock = clock
        self.writes = []

    def write(self, data):
        self.writes.append((self.clock.now(), bytes(data)))
        return len(data)


class FeederStress(unittest.TestCase):
    def test_seeded_connection_budget_all_supported_limits(self):
        seed = 0x9FEA7B23
        rng = random.Random(seed)
        print(f"fixture admission oracle seed={seed}")
        for total in range(1, 65):
            for concurrent in range(1, min(4, total) + 1):
                budget = FEED.ConnectionBudget(total, concurrent)
                accepted = active = 0
                for _ in range(80):
                    if active and rng.randrange(3) == 0:
                        budget.release()
                        active -= 1
                    else:
                        client = rng.choice(("127.0.0.1", "127.0.0.1", "::1", "outside.invalid"))
                        expected = accepted < total and client == "127.0.0.1" and active < concurrent
                        self.assertEqual(budget.try_acquire(client), expected)
                        accepted = min(total, accepted + 1)
                        active += int(expected)
                    self.assertEqual(budget.snapshot(), (accepted, active))
                    self.assertEqual(budget.exhausted(), accepted == total)
                while active:
                    budget.release()
                    active -= 1
                for _ in range(total + 5):
                    budget.try_acquire("outside.invalid")
                self.assertEqual(budget.snapshot(), (total, 0))
                self.assertFalse(budget.try_acquire("127.0.0.1"))
                with self.assertRaises(ValueError):
                    budget.release()
                self.assertEqual(budget.snapshot(), (total, 0))
        for args in ((0, 1), (65, 1), (4, 5), (1, 2), (64, 0), (True, 1), (1, True)):
            with self.assertRaises(ValueError):
                FEED.ConnectionBudget(*args)

    def test_parallel_saturated_and_exhausted_admission_never_leaks_a_permit(self):
        # Every admitted worker holds its slot until the main thread has
        # observed the whole wave. No socket/threaded HTTP server is created.
        budget = FEED.ConnectionBudget()
        for wave in range(8):
            beginning = threading.Barrier(9, timeout=5)
            observed = threading.Barrier(9, timeout=5)
            released = threading.Barrier(9, timeout=5)
            answers = [None] * 8

            def worker(index):
                beginning.wait()
                admitted = budget.try_acquire("127.0.0.1")
                answers[index] = admitted
                observed.wait()
                released.wait()
                if admitted:
                    budget.release()

            with ThreadPoolExecutor(max_workers=8) as pool:
                futures = [pool.submit(worker, index) for index in range(8)]
                beginning.wait()
                observed.wait()
                self.assertEqual(answers.count(True), 4)
                self.assertEqual(budget.snapshot(), ((wave + 1) * 8, 4))
                released.wait()
                for future in futures:
                    future.result(timeout=5)
            self.assertEqual(budget.snapshot(), ((wave + 1) * 8, 0))
        self.assertTrue(budget.exhausted())
        self.assertFalse(budget.try_acquire("127.0.0.1"))
        self.assertEqual(budget.snapshot(), (64, 0))

    def test_paced_deadline_prefix_matches_independent_chunk_schedule(self):
        rng = random.Random(0x7384B72D)
        for case in range(64):
            chunks = rng.randrange(1, 24)
            chunk_size = rng.randrange(4, 100)
            size = chunks * chunk_size - rng.randrange(chunk_size)
            body = bytes((n % 251 for n in range(size)))
            clock = FakeClock()
            writer = Writer(clock)
            # Never land exactly on a floating-point boundary here. The exact
            # deadline-after-write and cancellation edges have direct tests.
            cutoff = 31.0 if case % 5 == 0 else (rng.randrange(chunks) + 0.4) * 30.0 / chunks
            expected = sum(30.0 * index / chunks < cutoff for index in range(1, chunks + 1))
            completed = FEED.write_body(writer, body, slow=True, deadline=cutoff,
                                        stopped=lambda: False, now=clock.now, sleep=clock.sleep,
                                        chunk_size=chunk_size)
            self.assertEqual(completed, expected == chunks)
            self.assertEqual(len(writer.writes), expected)
            self.assertEqual(b"".join(data for _, data in writer.writes), body[: expected * chunk_size])
            for index, (at, data) in enumerate(writer.writes, start=1):
                self.assertAlmostEqual(at, 30.0 * index / chunks, places=7)
                self.assertLess(at, cutoff)
                self.assertLessEqual(len(data), chunk_size)
            self.assertLessEqual(clock.now(), cutoff + 1e-8 if not completed else 30.0 + 1e-8)

    def test_no_route_alias_even_when_an_extra_artifact_is_present(self):
        routes = {"/appcast.xml": ("application/rss+xml", b"fixture"),
                  "/update.zip": ("application/zip", b"archive")}
        for changed in ("", "/", "//update.zip", "/./update.zip", "/../update.zip", "/update.zip/",
                        "/Update.zip", "/update.zip?x=1", "/update.zip#x", "/%75pdate.zip",
                        "/update%2ezip", "/update.zip\x00", " /update.zip", "/update.zip\r\n",
                        "http://127.0.0.1:49152/update.zip", "/appcast.xml?query", "/fixture/private"):
            self.assertIsNone(FEED.exact_route({**routes, changed: ("text/plain", b"forbidden")}, changed))
        for exact, expected in routes.items():
            self.assertEqual(FEED.exact_route(routes, exact), expected)


if __name__ == "__main__":
    unittest.main()
