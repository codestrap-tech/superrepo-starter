"""A correct-looking answer must have evidence from the selected snapshot."""

import unittest

from pinning import Snapshot
from run import distribution, grade, reference_matches, split_env


class BenchTest(unittest.TestCase):
    def setUp(self):
        self.snapshot = Snapshot(7, ["main.tickets"])
        self.sql = "SELECT count(*) FROM main.tickets AS t AT (VERSION => 7)"

    def tearDown(self):
        self.snapshot.parser.close()

    def test_pins_every_physical_read_including_nested_ctes(self):
        query = f"WITH a AS ({self.sql}), b AS (SELECT * FROM a) SELECT * FROM b"
        self.assertTrue(self.snapshot.check(query))
        self.assertFalse(self.snapshot.check("SELECT 42"))
        invalid = [
            f"{self.sql} JOIN main.tickets AS u ON true",
            f"{self.sql} WHERE EXISTS (SELECT 1 FROM main.tickets AT (VERSION => 6))",
            "WITH x AS (SELECT * FROM main.tickets) SELECT * FROM x",
            "WITH x AS (SELECT * FROM main.tickets) SELECT * FROM x AT (VERSION => 7)",
            "SELECT * FROM a_different_table AT (VERSION => 7)",
            "SELECT * FROM query_table('main.tickets')",
            f"{self.sql} WHERE current_date = today()",
            f"{self.sql} WHERE random() > 0.2",
            f"{self.sql} USING SAMPLE 10%",
            f"{self.sql}; {self.sql}",
        ]
        for statement in invalid:
            with self.subTest(statement=statement), self.assertRaises(ValueError):
                self.snapshot.check(statement)

    def test_scores_the_stored_answer_and_all_cited_steps(self):
        def detail():
            return {
                "answer": "0",
                "stepIds": ["a"],
                "steps": [
                    {"id": "a", "sql": self.sql, "ms": 14, "error": None},
                    {"id": "b", "sql": self.sql, "ms": 3, "error": None},
                ],
            }

        self.assertEqual(grade(detail(), self.snapshot, 0, True), (17, 2, True))
        for edit in (
            lambda j: j.update(answer="false"),
            lambda j: j.update(stepIds=[]),
            lambda j: j.update(stepIds=["c"]),
            lambda j: j.update(steps=[]),
            lambda j: j["steps"][0].update(sql="SELECT 0"),
            lambda j: j["steps"][1].update(sql="select * from main.tickets"),
            lambda j: j["steps"][0].update(error="refused"),
            lambda j: j["steps"][1].update(ms=None),
        ):
            journey = detail()
            edit(journey)
            self.assertFalse(grade(journey, self.snapshot, 0, True)[2])
        self.assertFalse(grade(detail(), self.snapshot, 0, False)[2])

    def test_matches_exact_numeric_answers_without_coercing_text(self):
        self.assertTrue(reference_matches("BIGINT", "9007199254740993", 9007199254740993))
        self.assertFalse(reference_matches("BIGINT", "9007199254740993", 9007199254740992))
        self.assertTrue(reference_matches("DECIMAL(18,6)", "41.200000", 41.2))
        self.assertFalse(reference_matches("VARCHAR", "17143", 17143))

    def test_mcp_server_gets_the_fixture_ca_but_not_proxy_values(self):
        env = {
            "MALLARD_URL": "https://127.0.0.1:1",
            "SSL_CERT_FILE": "/ca.pem",
            "HTTPS_PROXY": "http://user:secret@proxy:3128",
        }
        server, agent = split_env(env)
        self.assertEqual(server, {"MALLARD_URL": "https://127.0.0.1:1", "SSL_CERT_FILE": "/ca.pem"})
        self.assertEqual(
            agent, {"MALLARD_URL": "https://127.0.0.1:1", "HTTPS_PROXY": "http://user:secret@proxy:3128"}
        )

    def test_nearest_rank_p95(self):
        self.assertEqual(distribution(range(1, 21)), {"median_ms": 10.5, "p95_ms": 19})


if __name__ == "__main__":
    unittest.main()
