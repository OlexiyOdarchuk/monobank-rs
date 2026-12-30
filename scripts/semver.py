"""Compare each publishable workspace package with its latest stable release."""
import json
import subprocess
import time
import urllib.error
import urllib.request


def baseline(versions, repository):
    # A name on crates.io can belong to another project before our first release.
    stable = (v["num"] for v in versions if not v["yanked"] and "-" not in v["num"]
              and v["repository"] == repository)
    return max(stable, key=lambda s: tuple(map(int, s.split("+")[0].split("."))), default=None)


def published_elsewhere(versions, repository):
    # After a rename of the repository every release looks like another project's.
    return bool(versions) and all(v["repository"] != repository for v in versions)


def command(name, baseline_version, version):
    args = ["cargo", "semver-checks", "-p", name, "--baseline-version", baseline_version]
    # Between releases the manifest has the published version, which the tool reads as
    # "nothing may be added". The next release may be a minor one.
    if version == baseline_version:
        args += ["--release-type", "minor"]
    return args


def releases(name):
    request = urllib.request.Request(
        f"https://crates.io/api/v1/crates/{name}",
        headers={"User-Agent": "monobank-rs CI (https://github.com/OlexiyOdarchuk/monobank-rs)"},
    )
    try:
        with urllib.request.urlopen(request, timeout=30) as response:
            return json.load(response)["versions"]
    except urllib.error.HTTPError as error:
        if error.code != 404:
            raise
        return []


def main():
    metadata = subprocess.check_output(["cargo", "metadata", "--format-version", "1",
                                        "--no-deps", "--locked"])
    for package in json.loads(metadata)["packages"]:
        if package["publish"] == []:
            continue
        name = package["name"]
        time.sleep(1)  # Stay within the crates.io API request budget.
        versions = releases(name)
        if published_elsewhere(versions, package["repository"]):
            raise SystemExit(f"{name}: crates.io has releases, but none from "
                             f"{package['repository']}; if the repository was renamed, "
                             "update scripts/semver.py")
        version = baseline(versions, package["repository"])
        if version is None:
            print(f"{name}: no stable release of this project yet", flush=True)
            continue
        subprocess.run(command(name, version, package["version"]), check=True)


if __name__ == "__main__":
    main()
