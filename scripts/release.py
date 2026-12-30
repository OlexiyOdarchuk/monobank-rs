"""Choose the same Cargo arguments for the dry run and the trusted publish step."""

import os
from pathlib import Path
import re
import tomllib


def publish_args(tag, packages, sdk_version, laravel_version):
    names = packages.split()
    if tag == f"monobank-laravel-v{laravel_version}" and laravel_version != "0.0.0":
        if names and names != ["monobank-laravel"]:
            raise ValueError("A Laravel tag can only publish monobank-laravel")
        return ["--package", "monobank-laravel"]
    if tag != f"v{sdk_version}" or sdk_version == "0.0.0":
        raise ValueError("The tag must match the SDK or Laravel release version")
    if not names:
        return ["--workspace", "--exclude", "monobank-laravel"]
    args = []
    for name in names:
        if name == "monobank-laravel" or not re.fullmatch(r"monobank(-[a-z]+)*", name):
            raise ValueError("Expected SDK crate names such as monobank-core")
        args.extend(["--package", name])
    return args


if __name__ == "__main__":
    sdk = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]
    laravel = tomllib.loads(Path("crates/monobank-laravel/Cargo.toml").read_text())["package"]
    try:
        args = publish_args(os.environ["GITHUB_REF_NAME"], os.environ["PACKAGES"],
                            sdk["version"], laravel["version"])
    except ValueError as error:
        raise SystemExit(str(error)) from None
    print(" ".join(args))
