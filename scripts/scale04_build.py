"""Process boundaries, compiler input isolation and execution oracles for scale04."""

from __future__ import annotations

import csv
import json
import os
from pathlib import Path
import shutil
import time

from scale04_inputs import apply_edit, generate
from scale04_journal import Journal, digest, files, fingerprint, read, save
from scale04_process import execute


def binary(stem):
    return (Path("target/release") / (stem + (".exe" if os.name == "nt" else ""))).resolve()


KG = binary("kg")
KGC = binary("kgc")
VM = binary("examples/scale04_vm")
JIT = binary("examples/scale04_jit")
DIAMOND = Path("crates/kagari/tests/fixtures/sdk/graph")
ENTRY = Path("crates/kagari-cli/tests/fixtures/diamond-entry.kgr")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def total_bytes(path):
    return sum(p.stat().st_size for p in path.rglob("*") if p.is_file())


def publish_tree(source, destination):
    # A recently closed file can transiently prevent a Windows directory
    # rename. Keep publication atomic and propagate persistent failures.
    for delay in (0.1, 0.3, 1.0):
        try:
            return source.rename(destination)
        except PermissionError as error:
            if getattr(error, "winerror", None) != 5 or destination.exists():
                raise
            time.sleep(delay)
    return source.rename(destination)


def product_path(path, output):
    # The Windows CLI can report a verbatim path while the driver uses
    # an ordinary drive path. Check the actual directory before rebasing.
    path = path.resolve(strict=True)
    output = output.resolve(strict=True)
    for parent in path.parents:
        if parent.name == output.name and parent.samefile(output):
            return path.relative_to(parent)
    raise ValueError(f"artifact outside output directory: {path}")


def prepare(root, case):
    layout = case["layout"]
    shape = "split" if layout == "pairs" else layout
    key = f'{case["size"]}-{shape}-{case["factor"]}'
    base = root / "inputs" / key
    if not base.exists():
        tmp = base.with_suffix(".building")
        if tmp.exists():
            shutil.rmtree(tmp)
        tree = tmp / "tree"
        if shape == "diamond":
            shutil.copytree(DIAMOND, tree)
            shutil.copyfile(ENTRY, tree / "src/lib.kgr")
            info = dict(packages={"rules": [], "combat": ["rules"], "loot": ["rules"],
                                  "server": ["combat", "loot"]}, roots=["server"])
        else:
            info = generate(tree, case["lines"], shape, case["factor"])
        save(tmp / "input.json", dict(info=info, files=files(tree)))
        publish_tree(tmp, base)
    manifest = read(base / "input.json")
    require(files(base / "tree") == manifest["files"], "immutable input changed")
    return base / "tree", manifest


def modify(tree, case):
    edit = case["edit"]
    if edit == "base":
        return []
    if case["layout"] == "diamond":
        source = tree / "combat/src/lib.kgr"
        entry = tree / "src/lib.kgr"
        text = source.read_text()
        changed = [source]
        if edit == "leaf":
            text = text.replace("19 +", "20 +")
        elif edit == "signature":
            text = text.replace("points()", "points(base: i32)").replace("19 +", "base +")
            entry.write_text(entry.read_text().replace("combat::points()", "combat::points(18)"))
            changed.append(entry)
        else:
            text = text.replace("bonus::<i32>", "bonus::<f64>").replace("bonus(1)", "bonus(1.0)")
        source.write_text(text)
    elif edit.startswith("patch"):
        game = tree / "game"
        changed = set()
        for patch in read(game / "reload_patches.json")["patches"][:int(edit[5:])]:
            path = game / patch["file"]
            path.write_bytes(patch["content"].encode())
            changed.add(path)
    else:
        return apply_edit(tree, edit)
    return sorted(p.relative_to(tree).as_posix() for p in changed)


def values(report):
    pair = [report["checksum"], report["broad"]]
    require(all(type(v) is int for v in pair), "missing numeric results")
    return pair


class Build:
    def __init__(self, journal: Journal, row):
        self.journal = journal
        self.root = journal.root
        self.row = row
        self.case = row["case"]
        self.layout = self.case["layout"]
        self.mode = self.case["mode"]
        self.edit = self.case["edit"]
        self.work = self.root / "work"
        self.tree = self.work / "source"
        self.output = self.work / "products"
        self.cache = self.output / "cache"
        self.prime = self.root / "primes" / (self.case["size"] + "-" + self.layout)
        self.packages = {}
        self.apps = {}
        self.answers = {}
        self.roots = []
        self.trace = self.case["trace"]

    def reference(self, mode="clean", edit="base", layout=None):
        for other in self.journal.latest.values():
            case = other["case"]
            if (case["size"] == self.case["size"] and case["layout"] == (layout or self.layout)
                    and case["mode"] == mode and case["edit"] == edit
                    and case["factor"] == "base" and not case["trace"] and not case["repeat"]
                    and case["roots"] == (1 if edit.startswith("patch") or case["layout"] == "diamond" else 2)
                    and other["status"] == "passed"):
                return other
        raise LookupError(f"missing prerequisite: {layout or self.layout} {mode} {edit}")

    def command(self, role, name, args, *, reject=False):
        cmd = list(map(str, args))
        stem = f'{self.row["attempt"]}-{len(self.row["processes"])}'
        env = os.environ.copy()
        env.pop("KAGARI_OBSERVE", None)
        log = self.root / "logs" / (stem + ".json")
        proc = dict(role=role, name=name, command=cmd, log=str(log))
        self.row["processes"].append(proc)
        if self.trace:
            trace = self.root / "traces" / (stem + ".csv")
            proc["trace"] = str(trace)
            env["KAGARI_OBSERVE"] = str(trace)
        path = self.root / "samples" / (self.row["attempt"] + ".json")
        save(path, self.row)
        result = execute(cmd, cwd=self.work, env=env)
        proc.update(wall_ns=result.wall_ns, cpu_ns=result.cpu_ns, peak_bytes=result.peak_bytes,
                    status=result.status)
        save(log, dict(stdout=result.stdout, stderr=result.stderr))
        save(path, self.row)
        if self.trace:
            with trace.open() as f:
                metrics = {r.pop("name"): {k: int(v) for k, v in r.items()} for r in csv.DictReader(f)}
            require("cli.total" in metrics or "host.total" in metrics, "incomplete observation")
            proc["metrics"] = metrics
        if reject:
            require(result.status == 1 and "E0229" in result.stdout and "leaf_salt" in result.stdout,
                    f"unexpected rejection {result.stdout[:600]} {result.stderr[:200]}")
        else:
            require(result.status == 0, f"{role} {name} exit {result.status} "
                    f"{result.stdout[:600]} {result.stderr[-600:]}")
        return result.stdout

    def restore(self):
        base, manifest = prepare(self.root, self.case)
        if self.work.exists():
            shutil.rmtree(self.work)
        shutil.copytree(base, self.tree)
        info = manifest["info"]
        self.packages = info["packages"]
        self.roots = info["roots"][:self.case["roots"]]
        changed = modify(self.tree, self.case)
        final = files(self.tree)
        original = manifest["files"]
        require(original.keys() == final.keys() and
                sorted(k for k in original if original[k] != final[k]) == changed, "unexpected diff")
        self.row.update(input=str(base), input_digest=fingerprint(final), changed=changed,
                        roots=self.roots, cache="empty")
        if self.mode in ("warm", "delivery", "prebuilt"):
            seed = self.reference()
            require(fingerprint(files(self.prime)) == seed["prime"], "prime changed")
            if self.mode == "prebuilt":
                shutil.copytree(self.prime / "units", self.output / "units")
            else:
                shutil.copytree(self.prime, self.output)
            self.row.update(cache=self.mode, seed=seed["attempt"])

    def project(self):
        for name in self.roots:
            cwd = self.tree if self.layout == "diamond" else self.tree / name
            args = ["--manifest-path", cwd / "Kagari.toml", "--offline", "--message-format=json"]
            if self.mode == "check":
                stdout = self.command("check", name, [KG, "check", *args])
                summary = json.loads(stdout.splitlines()[-1])
                require(summary["errors"] == 0 and summary["succeeded"] == 1, summary)
                self.answers[name] = "checked"
                continue
            flags = ["--no-incremental" if self.mode == "forced" else "--incremental"]
            if self.mode != "kbc":
                flags.append("--app")
            reject = self.edit == "invalid_rollback"
            stdout = self.command("build", name, [KG, "build", *args, *flags, "--jobs",
                                self.case["jobs"], "--target-dir", self.cache], reject=reject)
            if not reject:
                rows = map(json.loads, stdout.splitlines())
                [art] = [r for r in rows if r["type"] == "artifact"]
                self.apps[name] = [Path(art["path"]), *map(Path, art["dependencies"])]

    def libraries(self):
        # Remove each supplier immediately after capture so no consumer sees its sources.
        units = self.output / "units"
        closure = {}
        for name, direct in self.packages.items():
            upstream = set(direct).union(*(closure[d] for d in direct))
            closure[name] = upstream
            app = name in self.roots
            if not app and self.mode in ("prebuilt", "delivery"):
                shutil.rmtree(self.tree / name)
                continue
            out = self.output / "apps" / name if app else units / name
            args = [KGC, self.tree / name / "src/lib.kgr", "--name", name, "--kind",
                    "app" if app else "lib", "--profile", "dev", "--message-format=json",
                    "--out-dir", out]
            if app:
                args.append("--strip-debug")
            for dep in direct:
                args.append(f"--extern={dep}={units / dep}")
            for dep in sorted(upstream.difference(direct)):
                args.append(f"--dep-unit={units / dep}")
            args.extend(["--no-incremental"] if self.mode == "forced"
                        else ["--incremental", self.cache / name])
            reject = (self.edit == "invalid_rollback" and
                      any(path.startswith(name + "/") for path in self.row["changed"]))
            self.command("build" if app else "supplier", name, args, reject=reject)
            shutil.rmtree(self.tree / name)
            if reject:
                break
            if app:
                self.apps[name] = [out / f"{name}.kapp"]
            else:
                members = files(out)
                require(len(members) == 2, f"expected a pair for {name}")
                proc = self.row["processes"][-1]
                proc.update(members=members, pair_bytes=total_bytes(out),
                            retained_disk_bytes=total_bytes(self.output))

    def host(self, name, paths, *, jit=False):
        args = [JIT if jit else VM, "artifact", paths[0], "--broad"]
        for dep in paths[1:]:
            args.extend(["--dep", dep])
        if jit:
            args.append("--jit")
        if self.trace:
            args.append("--entries")
        report = json.loads(self.command("host", name, args))
        self.row["processes"][-1]["host"] = report
        require(report["bytes"] == sum(p.stat().st_size for p in paths), "artifact size mismatch")
        if jit:
            require(report["jit_entries"] > 0, "no native transfer")
        return values(report)

    def execute_products(self):
        shutil.rmtree(self.tree)
        if self.edit == "invalid_rollback":
            if self.mode == "warm":
                prior = self.reference()
                for name, paths in prior["artifacts"].items():
                    paths = [self.output / rel for rel in paths]
                    require(self.host(name, paths) == prior["oracle"][name], "lost prior result")
            self.answers = {"rejected": "E0229:leaf_salt"}
            return
        self.row["artifacts"] = {}
        self.row["hashes"] = {}
        for name, paths in self.apps.items():
            self.row["artifacts"][name] = [str(product_path(p, self.output)) for p in paths]
            self.row["hashes"][name] = [digest(p.read_bytes()) for p in paths]
            if self.layout == "diamond":
                output = self.command("host", name, [KG, "run", paths[0]])
                score = {"leaf": 43, "signature": 41}.get(self.edit, 42)
                require(output.strip() == f"score={score}", output)
                self.answers[name] = score
            else:
                self.answers[name] = self.host(name, paths)

    def resident(self):
        app = self.tree / "game"
        jit = self.mode == "jit"
        args = [JIT if jit else VM, "run", app / "Kagari.toml", "--broad",
                "--reload-spec", app / "reload_patches.json"]
        if jit:
            args.append("--jit")
        if self.trace:
            args.append("--entries")
        if self.mode == "resident":
            args.append("--files")
        report = json.loads(self.command("sdk", "game", args))
        self.row["sdk"] = report
        if jit:
            require(report["jit_entries"] > 0, "no native transfers")
        self.answers["game"] = values(report)
        require(len(report["reloads"]) == 6, "missing SDK edit")
        for i, result in enumerate(report["reloads"], 1):
            edit = "leaf" if i == 1 else f"patch{min(i, 5)}"
            expected = self.reference("forced", edit)["oracle"]["game"]
            require(result["ok"] == (i < 6) and values(result) == expected, result)
        require(values(report["recovery"]) == values(report["reloads"][2]), "failed recovery")

    def validate(self):
        if self.mode == "check":
            return
        if self.case["repeat"] and self.mode in ("warm", "forced"):
            first = self.reference("forced", self.edit)
            require(self.answers == first["oracle"] and first.get("hashes") == self.row.get("hashes"),
                    "repeated result differs")
        if self.mode == "warm":
            forced = self.reference("forced", self.edit)
            require(forced["input_digest"] == self.row["input_digest"], "different edited input")
            require(forced["oracle"] == self.answers, "forced result differs")
            require(forced["hashes"] == self.row["hashes"] if "hashes" in forced else
                    self.edit == "invalid_rollback", "different output bytes")
        if self.layout == "diamond":
            return
        if self.layout != "single" and (self.case["phase"] != "capacity" or any(
                r["case"]["size"] == self.case["size"] and r["case"]["layout"] == "single"
                and r["status"] == "passed" for r in self.journal.latest.values())):
            base = self.reference("forced" if self.edit != "base" else "clean", self.edit, "single")
            require(all(base["oracle"][k] == v for k, v in self.answers.items()), "layout mismatch")
        if self.edit == "base":
            if self.mode != "clean" or self.trace or self.case["repeat"]:
                base = self.reference()
                require(all(base["oracle"][k] == v for k, v in self.answers.items()), "baseline mismatch")
            if "viewer" in self.answers:
                checksum, broad = self.answers["game"]
                require(self.answers["viewer"] == [checksum, broad + 1], "second root mismatch")
            if self.case["size"] == "5k":
                require(self.answers["game"] == [471001068, 3285080179], "small oracle")
        elif self.edit != "invalid_rollback" and not self.edit.startswith("patch"):
            base = self.reference()["oracle"]
            for name, (checksum, broad) in self.answers.items():
                initial, trace = base[name]
                if self.edit in ("leaf", "fanout_l0"):
                    require(initial != checksum, "edit did not change checksum")
                else:
                    deltas = dict(private=16, signature=10, constant=44, trait=14, additive_decl=0,
                                  specialization=int(name == "viewer"))
                    require(initial == checksum, "unexpected checksum change")
                    if self.edit == "generic":
                        require(trace != broad, "generic not reached")
                    else:
                        require(trace + deltas[self.edit] == broad, "wrong implementation")

    def run(self):
        self.restore()
        if self.mode == "jitload":
            prior = self.reference()
            shutil.rmtree(self.tree)
            paths = [self.prime / p for p in prior["artifacts"]["game"]]
            require([digest(p.read_bytes()) for p in paths] == prior["hashes"]["game"], "stale host input")
            self.answers["game"] = self.host("game", paths, jit=True)
        elif self.mode in ("resident", "combined", "jit"):
            self.resident()
        else:
            if self.layout == "pairs":
                self.libraries()
            else:
                self.project()
            self.execute_products()
        self.validate()
        self.row["oracle"] = self.answers
        builds = [p for p in self.row["processes"] if self.mode == "jitload" or p["role"] != "host"]
        self.row.update(wall_ns=sum(p["wall_ns"] for p in builds),
                        cpu_ns=sum(p["cpu_ns"] for p in builds) if all(
                            p["cpu_ns"] is not None for p in builds) else None,
                        peak_bytes=max(p["peak_bytes"] for p in builds),
                        cache_bytes=total_bytes(self.cache))
        if (self.mode == "clean" and not self.trace and not self.case["repeat"]
                and self.case["factor"] == "base" and self.case["phase"] not in ("E", "capacity")):
            self.prime.parent.mkdir(exist_ok=True)
            if self.prime.exists():
                shutil.rmtree(self.prime)
            self.row["prime"] = fingerprint(files(self.output))
            publish_tree(self.output, self.prime)
