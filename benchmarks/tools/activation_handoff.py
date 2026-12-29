"""Bounded, standalone call protocol model, not a Kagari timing benchmark.

Run with `uv run python benchmarks/tools/activation_handoff.py`. Integers name
objects. None is a cleared reference. Relocation moves storage, not objects.
The model starts after expression evaluation, before admission of a Script call.
"""

from dataclasses import dataclass
from itertools import product


class Stop(Exception):
    """Injected execution fault, not an oracle failure."""


@dataclass(frozen=True)
class Case:
    width: int = 1
    prefix: int = 1
    mapped: bool = False
    reserve: str = "grow"
    outcome: str = "success"
    padded: bool = True
    old: bool = False


# An outer cleanup root, last-use closure receiver and live old destination.
LOCALS = [90, 91, 92]


def call(c, mutant=""):
    arguments = list(range(1, c.width + 1))
    captures = list(range(20, 20 + c.prefix))
    # Nonzero argument offset, an empty hole and a surplus write on one path.
    window = [None, *arguments, 96] if c.padded else arguments
    extent = len(LOCALS) + len(window)
    bank = LOCALS + window + ([93] if c.mapped else [])
    end = len(bank)
    wire = len(LOCALS) + int(c.padded) if c.width else 0
    base = end if c.mapped else (wire or len(LOCALS))
    if not c.mapped and not c.width:
        if mutant == "skip_empty_window":
            base = extent
        assert base == len(LOCALS), "empty outgoing base"
    view, published = 2, 2
    directory = {91: (1 if c.old else 2, 7)}  # defining image and unit-local index
    leases = ["outer"]
    effects = ["evaluate"]
    origin = "caller.call"
    reads = commits = pc = 0

    def select():
        nonlocal reads
        reads += 1
        return directory[bank[1]]

    def grow():
        nonlocal bank
        previous = bank
        bank = bank.copy()
        previous.clear()  # poison stale aliases

    def commit():
        nonlocal commits
        assert leases[-1] == selected, "owner at commit"
        bank[2] = bank[-1]
        commits += 1

    before = tuple(bank)
    selected = select()
    try:
        if c.reserve != "fit":
            saved = bank
            grow()
            if mutant == "stale_reserve":
                bank = saved
            if c.reserve == "deny":
                if mutant == "consume_on_deny":
                    bank.clear()
                raise Stop("storage")
            if mutant == "replay":
                effects.append("evaluate")
            assert tuple(bank) == before, "reservation relocated"
            if mutant == "resolve_again":
                selected = select()
        if c.outcome == "stack":
            raise Stop("stack")

        # Neither collection nor inspection can intervene until ownership changes.
        limit = base + c.prefix + c.width
        bank.extend([None] * max(0, limit - end))
        if mutant == "overwrite":
            bank[base:base + c.prefix] = captures
        bank[base + c.prefix:limit] = bank[wire:wire + c.width]
        bank[base:base + c.prefix] = captures
        if mutant != "keep_surplus":
            for i in range(len(LOCALS), extent):
                if not base <= i < limit:
                    bank[i] = None
        leases.append(selected)
        origin = "child.entry"
        if mutant == "lose_receiver":
            bank[1] = None
        assert bank[1] == 91, "last receiver read"
        bank[1] = None  # modeled retirement of this last-use input
        live = [90, 92, *arguments, *captures] + ([93] if c.mapped else [])
        assert sorted(v for v in bank if v is not None) == sorted(live), "child roots"
        if c.outcome == "import":
            raise Stop("import")
        effects.append((selected, tuple(bank[base:limit])))

        # A Host callback publishes, reenters and tries to return success even
        # after a nested error. Only an ordinary handled trap allows that.
        mark, owner = len(bank), len(leases)
        leases.append("nested")
        published += 1
        saved = bank
        try:
            bank.append(94)
            grow()
            assert set(live + [94]).issubset(bank), "suspended roots"
            effects.append(("inner", published if mutant == "adopt" else view))
            if c.outcome in ("cancel", "handled"):
                raise Stop(c.outcome)
        except Stop as nested:
            sticky = str(nested) == "cancel" and mutant != "swallow"
        else:
            sticky = False
        finally:
            del bank[mark:]
            del leases[owner:]
        if mutant == "stale_reentry":
            bank = saved
        assert len(bank) == mark and leases == ["outer", selected], "restore nested suffix"
        if sticky:
            origin = "nested.call"
            raise Stop("cancel")

        origin = "child.return"
        bank.append(95)
        if mutant == "early_retire":
            del bank[base:]
        if mutant == "release_lease":
            leases.pop()
        assert leases[-1] == selected, "result owner"
        assert {90, 92, 95}.issubset(bank), "conversion roots"
        if mutant in ("early_commit", "double_commit"):
            commit()
        if c.outcome == "convert":
            raise Stop("convert")
        if mutant == "drop_before_commit":
            leases.pop()
        commit()
        pc += 1
        status = "success"
    except Stop as fault:
        status = str(fault)
        if origin == "caller.call":
            assert tuple(bank) == before and leases == ["outer"], "denied staging"
        assert commits == 0, "unpublished result"
    finally:
        # Release staging and the admitted suffix, not the caller's mapped home.
        del leases[1:]
        del bank[end:]
        bank[len(LOCALS):extent] = [None] * len(window)
        bank[1] = None
    return status, origin, effects, pc, bank, leases, reads, commits


def oracle(c):
    # Immutable trace: no bank placement, reservations or frame stack.
    status = "success" if c.outcome == "handled" else c.outcome
    if c.reserve == "deny":
        status = "storage"
    site = {
        "storage": "caller.call", "stack": "caller.call", "import": "child.entry",
        "cancel": "nested.call", "convert": "child.return", "success": "child.return",
    }[status]
    effects = ["evaluate"]
    if status in ("cancel", "convert", "success"):
        logical = (*range(20, 20 + c.prefix), *range(1, c.width + 1))
        effects.extend([((1 if c.old else 2, 7), logical), ("inner", 2)])
    success = int(status == "success")
    restored = [90, None, 95 if success else 92] + [None] * (c.width + 2 * c.padded)
    return status, site, effects, success, restored + [93] * c.mapped, ["outer"], 1, success


def compare(case, mutant=""):
    fields = ("status", "origin", "effects", "pc", "bank", "leases", "selections", "commits")
    for key, got, expected in zip(fields, call(case, mutant), oracle(case), strict=True):
        assert got == expected, key


def main():
    if not __debug__:
        raise SystemExit("Run without Python -O; model assertions are required")
    cases = 0
    for inputs in product(range(5), range(4), (False, True), ("fit", "grow", "deny"),
                          ("stack", "import", "cancel", "handled", "convert", "success"),
                          (False, True), (False, True)):
        compare(Case(*inputs))
        cases += 1
    controls = {
        "consume_on_deny": (Case(reserve="deny"), "denied staging"),
        "stale_reserve": (Case(), "reservation relocated"),
        "replay": (Case(), "effects"),
        "resolve_again": (Case(), "selections"),
        "overwrite": (Case(), "child roots"),
        "skip_empty_window": (Case(width=0), "empty outgoing base"),
        "keep_surplus": (Case(width=0, prefix=0, mapped=True), "child roots"),
        "lose_receiver": (Case(), "last receiver read"),
        "adopt": (Case(old=True), "effects"),
        "swallow": (Case(outcome="cancel"), "status"),
        "stale_reentry": (Case(outcome="handled"), "restore nested suffix"),
        "release_lease": (Case(), "result owner"),
        "drop_before_commit": (Case(), "owner at commit"),
        "early_retire": (Case(), "conversion roots"),
        "early_commit": (Case(outcome="convert"), "unpublished result"),
        "double_commit": (Case(), "commits"),
    }
    for mutant, (case, reason) in controls.items():
        try:
            compare(case, mutant)
        except AssertionError as fault:
            assert str(fault) == reason, (mutant, fault, reason)
        else:
            raise AssertionError(f"undetected mutation: {mutant}")
    print(f"{cases} model cases passed; {len(controls)} designated negative controls detected")


if __name__ == "__main__":
    main()
