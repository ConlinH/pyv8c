"""Extract a versioned IDL snapshot from Chromium's parsed Web IDL database."""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from collections import defaultdict
from pathlib import Path

from tools.idl.evidence import collect_evidence
from tools.idl.schema import FORMAT, SCHEMA_VERSION, validate_document

EXTRACTOR_VERSION = "6"
DEFAULT_CHROMIUM_VERSION = "154.0.8030.0"
DEFAULT_V8_VERSION = "14.5.201.17"
_CHROMIUM_VERSION = re.compile(r"(MAJOR|MINOR|BUILD|PATCH)=([0-9]+)")
_V8_VERSION = re.compile(
    r"#define V8_(MAJOR_VERSION|MINOR_VERSION|BUILD_NUMBER|PATCH_LEVEL) ([0-9]+)"
)


def _sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _tree_digest(paths: list[Path], root: Path) -> str:
    digest = hashlib.sha256()
    for path in sorted(paths, key=lambda item: item.as_posix().casefold()):
        relative = path.relative_to(root).as_posix()
        digest.update(relative.encode("utf-8"))
        digest.update(b"\0")
        digest.update(bytes.fromhex(_sha256(path)))
    return digest.hexdigest()


def _version(path: Path, pattern: re.Pattern[str], keys: tuple[str, ...]) -> str:
    values = dict(pattern.findall(path.read_text(encoding="utf-8")))
    if pattern is _V8_VERSION:
        values = {
            "MAJOR": values.get("MAJOR_VERSION"),
            "MINOR": values.get("MINOR_VERSION"),
            "BUILD_NUMBER": values.get("BUILD_NUMBER"),
            "PATCH_LEVEL": values.get("PATCH_LEVEL"),
        }
    missing = [key for key in keys if not values.get(key)]
    if missing:
        raise ValueError(f"{path}: missing version fields {', '.join(missing)}")
    return ".".join(values[key] for key in keys)


def read_chromium_version(chromium_root: Path) -> str:
    return _version(
        chromium_root / "chrome" / "VERSION",
        _CHROMIUM_VERSION,
        ("MAJOR", "MINOR", "BUILD", "PATCH"),
    )


def read_v8_version(root: Path) -> str:
    return _version(
        root / "include" / "v8-version.h",
        _V8_VERSION,
        ("MAJOR", "MINOR", "BUILD_NUMBER", "PATCH_LEVEL"),
    )


def _attributes(value: object) -> list[str]:
    attrs = getattr(value, "extended_attributes", None)
    if attrs is None:
        return []
    return [item.syntactic_form for item in attrs]


def _exposure(value: object) -> list[str]:
    exposure = getattr(value, "exposure", None)
    if exposure is None:
        return []
    result = []
    for item in exposure.global_names_and_features:
        global_name = item.global_name
        feature = item.feature
        result.append(f"{global_name}@{feature}" if feature else global_name)
    return sorted(set(result))


def _source(value: object) -> dict[str, object]:
    debug = getattr(value, "debug_info", None)
    locations = list(getattr(debug, "all_locations", ()) or ())
    if not locations and getattr(debug, "location", None):
        locations = [debug.location]
    files = sorted({location.filepath.replace("\\", "/") for location in locations})
    line = min((location.line_number for location in locations), default=1)
    return {"files": files, "line": max(1, line)}


def _type(value: object, depth: int = 0) -> dict[str, object]:
    if depth > 64:
        raise ValueError("Chromium Web IDL type nesting exceeds 64")
    annotations = _attributes(value)
    if getattr(value, "is_nullable", False):
        result = {"kind": "nullable", "inner": _type(value.inner_type, depth + 1)}
    elif getattr(value, "is_union", False):
        result = {
            "kind": "union",
            "members": [_type(item, depth + 1) for item in value.member_types],
        }
    elif getattr(value, "is_sequence", False):
        result = {"kind": "sequence", "inner": _type(value.element_type, depth + 1)}
    elif getattr(value, "is_frozen_array", False):
        result = {"kind": "frozen_array", "inner": _type(value.element_type, depth + 1)}
    elif getattr(value, "is_observable_array", False):
        result = {"kind": "observable_array", "inner": _type(value.element_type, depth + 1)}
    elif getattr(value, "is_variadic", False):
        result = {"kind": "variadic", "inner": _type(value.element_type, depth + 1)}
    elif getattr(value, "is_record", False):
        result = {
            "kind": "record",
            "key": _type(value.key_type, depth + 1),
            "value": _type(value.value_type, depth + 1),
        }
    elif getattr(value, "is_promise", False):
        result = {"kind": "promise", "inner": _type(value.result_type, depth + 1)}
    elif getattr(value, "is_typedef", False):
        result = {
            "kind": "typedef",
            "name": str(value.identifier),
            "inner": _type(value.original_type, depth + 1),
        }
    else:
        syntax = value.syntactic_form
        raw_annotations = value.extended_attributes.syntactic_form
        if raw_annotations != "[]" and syntax.startswith(raw_annotations):
            syntax = syntax[len(raw_annotations) :].strip()
        result = {"kind": "named", "name": syntax}
    if annotations:
        result["annotations"] = annotations
    return result


def _argument(value: object) -> dict[str, object]:
    default = value.default_value
    default_text = None if default is None else default.literal
    return {
        "name": str(value.identifier),
        "type": _type(value.idl_type),
        "optionality": str(value.optionality),
        "default": default_text,
        "extended_attributes": _attributes(value),
    }


def _operation_special(value: object) -> str:
    for flag, name in (
        ("is_getter", "getter"),
        ("is_setter", "setter"),
        ("is_deleter", "deleter"),
        ("is_stringifier", "stringifier"),
        ("is_iterator", "iterator"),
    ):
        if getattr(value, flag, False):
            return name
    return ""


def _operation_member(operations: list[object]) -> dict[str, object]:
    first = operations[0]
    overloads = []

    def overload_index(operation: object) -> int:
        try:
            return operation.overload_index
        except AttributeError:
            return 0

    for operation in sorted(operations, key=overload_index):
        overloads.append(
            {
                "arguments": [_argument(argument) for argument in operation.arguments],
                "required_arguments": operation.num_of_required_arguments,
                "return_type": _type(operation.return_type),
                "exposure": _exposure(operation),
                "extended_attributes": _attributes(operation),
                "source": _source(operation),
            }
        )
    return {
        "kind": "operation",
        "name": str(first.identifier),
        "static": bool(first.is_static),
        "declared_in": str((first.owner_mixin or first.owner).identifier),
        "exposure": _exposure(first),
        "extended_attributes": _attributes(first),
        "source": _source(first),
        "overloads": overloads,
        "special": _operation_special(first),
    }


def _specials(interface: object) -> list[dict[str, object]]:
    result = []
    for name in ("iterable", "async_iterable", "maplike", "setlike"):
        value = getattr(interface, name, None)
        if value is None:
            continue
        result.append(
            {
                "kind": name,
                "key_type": _type(value.key_type) if getattr(value, "key_type", None) else None,
                "value_type": _type(value.value_type)
                if getattr(value, "value_type", None)
                else None,
                "default_iterator": (
                    "entries"
                    if name == "maplike"
                    or (name == "iterable" and getattr(value, "key_type", None))
                    else "values"
                    if name in {"iterable", "setlike"}
                    else None
                ),
                "extended_attributes": _attributes(value),
                "source": _source(value),
            }
        )
    indexed = getattr(interface, "indexed_and_named_properties", None)
    if indexed is not None:
        result.append(
            {
                "kind": "indexed_named_properties",
                "key_type": None,
                "value_type": None,
                "default_iterator": None,
                "extended_attributes": _attributes(indexed),
                "source": _source(indexed),
            }
        )
    stringifier = getattr(interface, "stringifier", None)
    if stringifier is not None:
        result.append(
            {
                "kind": "stringifier",
                "key_type": None,
                "value_type": None,
                "default_iterator": None,
                "extended_attributes": _attributes(stringifier),
                "source": _source(stringifier),
            }
        )
    return result


def _interface(value: object) -> dict[str, object]:
    grouped: dict[tuple[str, bool, str], list[object]] = defaultdict(list)
    for operation in getattr(value, "operations", ()):
        grouped[
            (str(operation.identifier), bool(operation.is_static), _operation_special(operation))
        ].append(operation)
    members: list[dict[str, object]] = [
        _operation_member(operations) for operations in grouped.values()
    ]
    for attribute in getattr(value, "attributes", ()):
        members.append(
            {
                "kind": "attribute",
                "name": str(attribute.identifier),
                "static": bool(attribute.is_static),
                "declared_in": str((attribute.owner_mixin or attribute.owner).identifier),
                "exposure": _exposure(attribute),
                "extended_attributes": _attributes(attribute),
                "source": _source(attribute),
                "type": _type(attribute.idl_type),
                "readonly": bool(attribute.is_readonly),
                "stringifier": bool(getattr(attribute, "is_stringifier", False)),
            }
        )
    for constant in getattr(value, "constants", ()):
        literal = getattr(constant, "value", None)
        members.append(
            {
                "kind": "constant",
                "name": str(constant.identifier),
                "static": True,
                "declared_in": str(
                    (getattr(constant, "owner_mixin", None) or constant.owner).identifier
                ),
                "exposure": _exposure(constant),
                "extended_attributes": _attributes(constant),
                "source": _source(constant),
                "type": _type(constant.idl_type),
                "value": literal.literal,
            }
        )
    members.sort(key=lambda item: (str(item["kind"]), str(item["name"]), bool(item["static"])))
    kind = (
        "callback_interface"
        if getattr(value, "is_callback_interface", False)
        else "mixin"
        if getattr(value, "is_mixin", False)
        else "namespace"
        if getattr(value, "is_namespace", False)
        else "interface"
    )
    constructors = []
    for constructor in sorted(
        getattr(value, "constructors", ()), key=lambda item: item.overload_index
    ):
        constructors.append(
            {
                "arguments": [_argument(argument) for argument in constructor.arguments],
                "required_arguments": constructor.num_of_required_arguments,
                "extended_attributes": _attributes(constructor),
                "exposure": _exposure(constructor),
                "source": _source(constructor),
            }
        )
    includes = sorted(
        {
            str(owner.identifier)
            for member in (
                *getattr(value, "operations", ()),
                *getattr(value, "attributes", ()),
                *getattr(value, "constants", ()),
            )
            if (owner := getattr(member, "owner_mixin", None)) is not None
        }
    )
    return {
        "id": f"interface:{value.identifier}",
        "name": str(value.identifier),
        "kind": kind,
        "parent": str(value.inherited.identifier) if getattr(value, "inherited", None) else None,
        "includes": includes,
        "exposure": _exposure(value),
        "extended_attributes": _attributes(value),
        "members": members,
        "constructors": constructors,
        "constructor_binding": [],
        "specials": _specials(value),
        "source": _source(value),
    }


def _definition_records(database: object) -> list[dict[str, object]]:
    definitions: list[dict[str, object]] = []
    for value in database.dictionaries:
        members = []
        for member in getattr(value, "own_members", value.members):
            default = member.default_value
            members.append(
                {
                    "name": str(member.identifier),
                    "type": _type(member.idl_type),
                    "required": bool(member.is_required),
                    "default": None if default is None else default.literal,
                    "extended_attributes": _attributes(member),
                    "source": _source(member),
                }
            )
        definitions.append(
            {
                "id": f"dictionary:{value.identifier}",
                "name": str(value.identifier),
                "kind": "dictionary",
                "parent": str(value.inherited.identifier) if value.inherited else None,
                "members": members,
                "extended_attributes": _attributes(value),
                "source": _source(value),
            }
        )
    for value in database.enumerations:
        definitions.append(
            {
                "id": f"enum:{value.identifier}",
                "name": str(value.identifier),
                "kind": "enum",
                "values": [{"name": item} for item in value.values],
                "extended_attributes": _attributes(value),
                "source": _source(value),
            }
        )
    typedef_groups: dict[str, list[object]] = defaultdict(list)
    for value in database.typedefs:
        typedef_groups[str(value.identifier)].append(value)
    for name, values in sorted(typedef_groups.items()):
        if len(values) != 1:
            raise ValueError(f"duplicate Web IDL typedef {name}")
        value = values[0]
        definitions.append(
            {
                "id": f"typedef:{name}",
                "name": name,
                "kind": "typedef",
                "type": _type(value.idl_type),
                "extended_attributes": _attributes(value),
                "source": _source(value),
            }
        )
    callback_groups: dict[str, list[object]] = defaultdict(list)
    for value in database.callback_functions:
        callback_groups[str(value.identifier)].append(value)
    for name, values in sorted(callback_groups.items()):
        signatures = []
        for value in values:
            signatures.append(
                {
                    "arguments": [_argument(argument) for argument in value.arguments],
                    "required_arguments": value.num_of_required_arguments,
                    "return_type": _type(value.return_type),
                }
            )
        definitions.append(
            {
                "id": f"callback:{name}",
                "name": name,
                "kind": "callback_function",
                "signatures": signatures,
                "extended_attributes": _attributes(values[0]),
                "source": _source(values[0]),
            }
        )
    for value in database.observable_arrays:
        name = str(value.identifier)
        definitions.append(
            {
                "id": f"observable_array:{name}",
                "name": name,
                "kind": "observable_array",
                "element_type": _type(value.element_type),
                "extended_attributes": _attributes(value),
                "source": _source(value),
            }
        )
    return sorted(definitions, key=lambda item: (str(item["kind"]), str(item["name"])))


def _load_chromium_database(chromium_root: Path, database_path: Path):
    scripts = chromium_root / "third_party" / "blink" / "renderer" / "bindings" / "scripts"
    if not scripts.is_dir():
        raise ValueError(f"Chromium Web IDL implementation not found: {scripts}")
    sys.path.insert(0, str(scripts))
    try:
        from web_idl import file_io
    except ImportError as error:
        raise ValueError(f"cannot import Chromium's Web IDL database reader: {error}") from error
    return file_io.read_pickle_file(database_path)


def ninja_manifest_digest(path: Path, version: str) -> str:
    """Recover the four database input lists without hashing machine-local Ninja commands."""
    with path.with_name("build.ninja").open(encoding="utf-8") as build:
        if not any(f"./cronet.{version}.dll.lib" in line.split() for line in build):
            raise ValueError(f"cannot confirm Chromium {version} in {build.name}")
    prefix = "build gen/third_party/blink/renderer/bindings/web_idl_in_"
    groups = ("core", "modules", "core_testing", "modules_testing")
    inputs = {}
    with path.open(encoding="utf-8") as ninja:
        for line in ninja:
            if not line.startswith(prefix) or ".pickle:" not in line:
                continue
            group = line[len(prefix) :].split(".pickle:", 1)[0].replace("_for_testing", "_testing")
            if group not in groups:
                continue
            files = [s.removeprefix("../../") for s in line.split() if s.endswith(".idl")]
            if group in inputs or not files:
                raise ValueError(f"invalid Ninja IDL inputs: {group}")
            inputs[group] = files
    if set(inputs) != set(groups):
        raise ValueError(f"incomplete Ninja IDL inputs: {path}")
    manifest = json.dumps({key: inputs[key] for key in groups}, indent=2) + "\n"
    return hashlib.sha256(manifest.encode()).hexdigest()


def extract_document(
    chromium_root: Path,
    database_path: Path,
    bindings_dir: Path,
    source_manifest: Path,
    *,
    chromium_version: str = DEFAULT_CHROMIUM_VERSION,
    expected_v8: str = DEFAULT_V8_VERSION,
) -> dict[str, object]:
    chromium_root = chromium_root.resolve()
    database_path = database_path.resolve()
    bindings_dir = bindings_dir.resolve()
    source_manifest = source_manifest.resolve()
    version = read_chromium_version(chromium_root)
    v8_version = read_v8_version(chromium_root / "v8")
    if version != chromium_version or v8_version != expected_v8:
        raise ValueError(
            f"extraction source mismatch: Chromium {version} / V8 {v8_version}; "
            f"expected Chromium {chromium_version} / V8 {expected_v8}"
        )
    ninja = database_path.parent == bindings_dir
    build_dir = source_manifest.parent if ninja else database_path.parent
    expected_manifest = build_dir / ("toolchain.ninja" if ninja else "source-manifest.json")
    expected_bindings = build_dir / "gen" / "third_party" / "blink" / "renderer" / "bindings"
    if source_manifest != expected_manifest.resolve():
        raise ValueError(f"source manifest must belong to the database build: {expected_manifest}")
    if bindings_dir != expected_bindings.resolve():
        raise ValueError(
            f"bindings directory must belong to the database build: {expected_bindings}"
        )
    if not source_manifest.is_file():
        raise ValueError(f"source manifest not found: {source_manifest}")
    source_digest = (
        ninja_manifest_digest(source_manifest, version) if ninja else _sha256(source_manifest)
    )
    generated_files = sorted(bindings_dir.rglob("v8_*.cc"))
    if not generated_files:
        raise ValueError(f"no generated v8_*.cc files under {bindings_dir}")
    database = _load_chromium_database(chromium_root, database_path)
    interfaces = [
        _interface(item)
        for item in (
            *database.interfaces,
            *database.interface_mixins,
            *database.namespaces,
            *database.callback_interfaces,
        )
    ]
    interfaces.sort(key=lambda item: str(item["name"]))
    definitions = _definition_records(database)
    report = collect_evidence(generated_files, bindings_dir, interfaces, definitions)
    document = {
        "format": FORMAT,
        "schema_version": SCHEMA_VERSION,
        "sources": {
            "chromium_version": version,
            "v8_version": v8_version,
            "web_idl_database_sha256": _sha256(database_path),
            "bindings_manifest_sha256": _tree_digest(generated_files, bindings_dir),
            "source_manifest_sha256": source_digest,
            "extractor_version": EXTRACTOR_VERSION,
        },
        "interfaces": interfaces,
        "definitions": definitions,
        "report": report,
    }
    validate_document(document)
    return document


def version_arguments(parser: argparse.ArgumentParser) -> None:
    def version(text: str) -> str:
        if not re.fullmatch(r"[0-9]+(?:\.[0-9]+){3}", text):
            raise argparse.ArgumentTypeError("expected a four-part version")
        return text

    parser.add_argument("--chromium-version", type=version, default=DEFAULT_CHROMIUM_VERSION)
    parser.add_argument("--v8-version", type=version, default=DEFAULT_V8_VERSION)


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Extract typed Web IDL and V8 installation evidence from one Chromium build."
    )
    version_arguments(parser)
    parser.add_argument("--chromium-root", type=Path, required=True)
    parser.add_argument("--web-idl-database", type=Path, required=True)
    parser.add_argument("--bindings-dir", type=Path, required=True)
    parser.add_argument("--source-manifest", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    document = extract_document(
        args.chromium_root,
        args.web_idl_database,
        args.bindings_dir,
        args.source_manifest,
        chromium_version=args.chromium_version,
        expected_v8=args.v8_version,
    )
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        json.dumps(document, ensure_ascii=False, sort_keys=True, separators=(",", ":")) + "\n",
        encoding="utf-8",
    )
    report = document["report"]
    print(
        json.dumps(
            {
                "chromium_version": document["sources"]["chromium_version"],
                "interfaces": len(document["interfaces"]),
                "binding_evidence": report["binding_evidence"],
                "matched_evidence": report["matched_evidence"],
                "synthetic_iterator_evidence": report["synthetic_iterator_evidence"],
                "unmatched_evidence": len(report["unmatched_evidence"]),
                "unmatched_samples": report["unmatched_evidence"][:20],
            },
            ensure_ascii=False,
            indent=2,
        )
    )
    if report["unmatched_evidence"]:
        print(
            "unmatched generated bindings; see the complete records in the output report",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
