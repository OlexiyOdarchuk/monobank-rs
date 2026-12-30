"""Tests for report-vocab.py: which statuses a route gets from the specs."""

import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

_spec = importlib.util.spec_from_file_location("report_vocab", Path(__file__).with_name("report-vocab.py"))
vocab = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(vocab)


def operation(*statuses):
    return {"responses": {str(status): {} for status in statuses}}


def routes_of(acquiring, portal):
    """The routes of spec files where only the two acquiring specs have paths."""
    with tempfile.TemporaryDirectory() as directory:
        specs = Path(directory)
        for name in ["personal", "corporate", "openbanking", "installment"]:
            (specs / f"{name}.json").write_text(json.dumps({"paths": {}}))
        (specs / "corp-api.yaml").write_text("paths: {}\n")
        (specs / "acquiring.json").write_text(json.dumps({"paths": acquiring}))
        if portal is not None:
            (specs / "acquiring-portal.json").write_text(json.dumps({"paths": portal}))
        routes, _ = vocab.read_specs(specs)
    return routes


class AcquiringStatuses(unittest.TestCase):
    def test_a_route_of_both_specs_gets_the_statuses_of_both(self):
        routes = routes_of({"/a": {"get": operation(200, 405)}}, {"/a": {"get": operation(200, 409)}})
        self.assertEqual(routes, {"GET /a": {"client": "acquiring", "statuses": [200, 405, 409]}})

    def test_a_route_of_one_spec_alone_gets_its_statuses(self):
        # The portal writes the query into some of its paths.
        routes = routes_of(
            {"/redoc": {"get": operation(200)}},
            {"/portal?id={id}": {"post": operation(200, 400)}},
        )
        self.assertEqual(
            routes,
            {
                "GET /redoc": {"client": "acquiring", "statuses": [200]},
                "POST /portal": {"client": "acquiring", "statuses": [200, 400]},
            },
        )

    def test_without_the_portals_spec_nothing_is_written(self):
        # Going on would drop the statuses of the routes only the portal has.
        with self.assertRaises(FileNotFoundError):
            routes_of({}, None)


class GoNames(unittest.TestCase):
    def names(self, files):
        with tempfile.TemporaryDirectory() as directory:
            go = Path(directory)
            for file, tags in files.items():
                path = go / file
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("".join(f'X string `json:"{tag}"`\n' for tag in tags))
            return vocab.go_fields(go)

    def test_the_webhook_relays_own_protocol_is_not_read(self):
        names = self.names(
            {
                "webhook/relay/filter.go": ["direction", "minAmount"],
                "webhook/parse.go": ["statementItem"],
                "acquiring/invoice.go": ["invoiceId"],
                "acquiring/invoice_test.go": ["onlyInATest"],
            }
        )
        self.assertEqual(names, {"statementItem", "invoiceId"})

    def test_a_name_the_bank_never_sends_is_left_out(self):
        names = self.names(
            {
                "personal/client.go": ["webHookUrl", "filter"],
                "business/webhook_handler.go": ["error"],
                "acquiring/monopay_sign.go": ["requestId", "payloadBase64"],
            }
        )
        self.assertEqual(names, {"webHookUrl", "requestId"})


if __name__ == "__main__":
    unittest.main()
