"""Steps of a tool, each printed with what it gave or the error it met."""

import decimal
import re


def shown(value):
    """`value` without what differs between two runs."""
    if isinstance(value, dict):
        return {k: shown(v) for k, v in value.items()}
    if isinstance(value, (list, tuple, set)):
        return [shown(v) for v in value]
    if isinstance(value, decimal.Decimal):
        return str(value)
    return re.sub(r"0x[0-9a-f]+", "0x", repr(value)) if not isinstance(value, (str, int)) else value


def failed(error):
    """What a server said, in one line."""
    lines = [line.strip() for line in str(error).split("\n")]
    said = [line for line in lines if line and not line.startswith(("[", "LINE", "^", "("))]
    text = said[0] if said else lines[0]
    return re.sub(r"^\(\S+\) ", "", text)


def step(tool, name, run):
    """Runs one step; what fails is told of and does not stop the others."""
    try:
        print(f"{tool} {name}: {shown(run())}", flush=True)
    except Exception as e:  # noqa: BLE001 - any error of any library is the result
        print(f"{tool} {name}: ERROR {failed(e)}", flush=True)
