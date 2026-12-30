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

root = Path(__file__).resolve().parents[1]
go = Path(sys.argv[1])
fields = {"data", "type", "statementItem", "metadata", "account"}
routes = {}
def collect(node):
    if isinstance(node, dict):
        fields.update(node.get("properties", {}))
        for value in node.values():
            collect(value)
    if isinstance(node, list):
        for value in node:
            collect(value)
for name in ["personal","corporate","acquiring","openbanking","installment","corp-api"]:
    file = root / "specs" / (name + (".yaml" if name == "corp-api" else ".json"))
    spec = yaml.safe_load(file.read_text()) if name == "corp-api" else json.loads(file.read_text())
    collect(spec)
    for path, operations in spec["paths"].items():
        for method, op in operations.items():
            if method in ["get","post","put","patch","delete"]:
                key = method.upper()+" "+path.split("?")[0]
                routes.setdefault(key, {"client":"business" if name=="corp-api" else name,"statuses":[]})
                routes[key]["statuses"]=sorted(set(routes[key]["statuses"]) | {int(code) for code in op["responses"] if str(code).isdigit()})
for folder in ["bank","personal","corporate","business","acquiring","installment","openbanking","jar","webhook"]:
    for f in (go / folder).rglob("*.go"):
        if not f.name.endswith("_test.go"):
            fields.update(re.findall(r'json:"([A-Za-z0-9_]+)',f.read_text()))
for f in (root/"crates").glob("monobank-*/src/**/*.rs"):
    src=f.read_text().split("#[cfg(test)]\nmod tests")[0]
    fields.update(re.findall(r'serde\(rename = "([A-Za-z0-9_]+)"',src))
    for path in re.findall(r'doc\(alias = "(/[^"]+)"',src):
        for method in re.findall(r'(GET|POST|PUT|PATCH|DELETE) '+re.escape(path)+r'(?=[\s`?])',src):
            client=f.relative_to(root).parts[1].removeprefix('monobank-')
            routes.setdefault(method+" "+path,{"client":client,"statuses":[]})
# No spec covers the jars, and this route's docs name it with its host, which the scan
# above does not read.
routes.setdefault("POST /api/handler", {"client":"personal","statuses":[]})
# Names a Rust model reads from its field's own name (no rename), which the scan above
# does not see; each crate's `report_names_tests` lists any new one. `tppMessages` is
# read by a function-local struct (openbanking's `client_messages`) the tests cannot name.
fields.update(["closed", "pending", "tppMessages"])
fields=sorted(f for f in fields if re.fullmatch('[A-Za-z0-9_]+',f))
where=sorted([*routes, *("webhook:"+name for name in ["statement","acquiring","installment","business"])])
for file, obj in [("edge/report/where.json",where),("edge/report/fields.json",fields),("crates/monobank-core/src/report/vocabulary.json",dict(fields=fields,routes=routes))]:
    (root/file).write_text(json.dumps(obj,sort_keys=True,indent=2)+"\n")
