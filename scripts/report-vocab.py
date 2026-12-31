"""Rebuild the shared v1 report vocabulary after a spec or SDK change (#127).

Writes edge/report/where.json, edge/report/fields.json and
crates/monobank-core/src/report/vocabulary.json from monobank's specs (run
scripts/spec-drift.py first), go-monobank-sdk's `json` tags and this workspace's
serde renames and doc aliases. Needs PyYAML.

    python3 scripts/report-vocab.py ../go-monobank-sdk

Review the diff: a name added here becomes one the Worker accepts in a report.
"""
import json
import re
import sys
from pathlib import Path
import yaml

# The specs as scripts/spec-drift.py saves them, and whose client each one is. The docs
# portal's acquiring spec has routes and statuses the ReDoc one lacks.
SPECS = {
    "personal.json": "personal",
    "corporate.json": "corporate",
    "acquiring.json": "acquiring",
    "acquiring-portal.json": "acquiring",
    "openbanking.json": "openbanking",
    "installment.json": "installment",
    "corp-api.yaml": "business",
}


# Names go-monobank-sdk tags that the bank never sends, in an answer or in a delivery. A
# spec that names one as a property still brings it in.
NOT_THE_BANKS = {
    "error": "what a merchant's handler may answer to a corp-api webhook",
    "filter": "the webhook relay's own protocol, sent along with the webhook address",
    "payloadBase64": "a parameter the merchant makes for the MonoPay widget",
}


def go_fields(go):
    """The names of go-monobank-sdk's `json` tags that may be the bank's."""
    fields = set()
    for folder in ["bank", "personal", "corporate", "business", "acquiring", "installment", "openbanking", "jar", "webhook"]:
        for f in (go / folder).rglob("*.go"):
            # The relay is a server of the Go SDK's own: what it reads is not the bank's.
            if f.name.endswith("_test.go") or f.relative_to(go).parts[:2] == ("webhook", "relay"):
                continue
            fields.update(re.findall(r'json:"([A-Za-z0-9_]+)', f.read_text(encoding="utf-8")))
    return fields - set(NOT_THE_BANKS)


def collect(node, fields):
    if isinstance(node, dict):
        fields.update(node.get("properties", {}))
        for value in node.values():
            collect(value, fields)
    if isinstance(node, list):
        for value in node:
            collect(value, fields)


def read_specs(specs):
    """The routes of the specs, each with the statuses any of them lists, and the names
    of their properties."""
    routes, fields = {}, set()
    for file, client in SPECS.items():
        text = (specs / file).read_text(encoding="utf-8")
        spec = yaml.safe_load(text) if file.endswith(".yaml") else json.loads(text)
        # The portal's spec only adds routes and statuses: its names are not collected.
        if file != "acquiring-portal.json":
            collect(spec, fields)
        for path, operations in spec["paths"].items():
            for method, op in operations.items():
                if method in ["get", "post", "put", "patch", "delete"]:
                    key = method.upper() + " " + path.split("?")[0]
                    route = routes.setdefault(key, {"client": client, "statuses": []})
                    listed = {int(code) for code in op["responses"] if str(code).isdigit()}
                    route["statuses"] = sorted(set(route["statuses"]) | listed)
    return routes, fields


def main(go):
    root = Path(__file__).resolve().parents[1]
    routes, fields = read_specs(root / "specs")
    fields.update(["data", "type", "statementItem", "metadata", "account"])
    fields.update(go_fields(go))
    for f in (root/"crates").glob("monobank-*/src/**/*.rs"):
        # The core has no endpoints or answers of the bank: its doc examples name made-up
        # routes, and its own types (the webhook relay's) are not in any report.
        if f.relative_to(root).parts[1] == "monobank-core":
            continue
        src=f.read_text().split("#[cfg(test)]\nmod tests")[0]
        fields.update(re.findall(r'serde\(rename = "([A-Za-z0-9_]+)"',src))
        for path in re.findall(r'doc\(alias = "(/[^"]+)"',src):
            # As `GET /path`, or with the host, `GET https://host/path`.
            for method in re.findall(r'(GET|POST|PUT|PATCH|DELETE) (?:https://[A-Za-z0-9.-]+)?'+re.escape(path)+r'(?=[\s`?])',src):
                client=f.relative_to(root).parts[1].removeprefix('monobank-')
                routes.setdefault(method+" "+path,{"client":client,"statuses":[]})
    # Names a Rust model reads from its field's own name (no rename), which the scan above
    # does not see; each crate's `report_names_tests` lists any new one. `tppMessages` is
    # read by a function-local struct (openbanking's `client_messages`) the tests cannot name.
    fields.update(["closed", "pending", "tppMessages"])
    fields=sorted(f for f in fields if re.fullmatch('[A-Za-z0-9_]+',f))
    where=sorted([*routes, *("webhook:"+name for name in ["statement","acquiring","installment","business"])])
    for file, obj in [("edge/report/where.json",where),("edge/report/fields.json",fields),("crates/monobank-core/src/report/vocabulary.json",dict(fields=fields,routes=routes))]:
        (root/file).write_text(json.dumps(obj,sort_keys=True,indent=2)+"\n")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
