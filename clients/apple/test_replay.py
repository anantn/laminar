import csv
import io
import tomllib
import unittest

from replay import replay


class ReplayTests(unittest.TestCase):
    def test_idle_outage_and_route_change(self):
        rows = csv.DictReader(io.StringIO("""elapsed_ms,rtt_ns,rx_bps,loss_bp,path,interface,status
250,80000000,1400000,50,tailnet,pdp_ip0,satisfied
500,70000000,0,0,tailnet,pdp_ip0,satisfied
750,70000000,0,0,tailnet,,unsatisfied
1000,8000000,12000000,1,"internet, direct",en0,satisfied
"""))
        profile = tomllib.loads(replay(rows))
        self.assertEqual(profile["down"], profile["up"])
        link = profile["down"]
        self.assertEqual(link["loss"]["ppm"], 5000)
        self.assertEqual(link["delay_ms"], 40)
        self.assertEqual(link["path_change"]["rate_bps"], 1400000)
        self.assertTrue(link["path_change"]["keep_queue"])
        self.assertFalse(link["additional_changes"][0]["keep_queue"])
        self.assertEqual(link["outages"], [{"start_ms": 750, "end_ms": 1000}])

    def test_unusable_samples(self):
        with self.assertRaises(ValueError):
            replay([])
        with self.assertRaises(ValueError):
            replay([dict(elapsed_ms="1", status="unsatisfied")] * 2)
