"""Bind the archived Direct harness to the requested model only inside this process."""
from pathlib import Path
import sys
from unittest.mock import patch

HERE = Path(__file__).resolve().parent
BENCH = HERE.parent
ROOT = BENCH.parents[1]
sys.path.insert(0, str(BENCH/'flex'))
import trace_trial
from trace_trial import sample, trial
from trial import life, require

PROFILE = dict(model="openai/gpt-6.3-astra", thinkingLevel="low")


def empty_transport(msg):
    return (msg.get("stopReason") == "error" and not msg.get("responseId") and not msg.get("content")
            and not msg.get("usage", {}).get("totalTokens") and bool(msg.get("errorMessage"))
            and (msg.get("provider"),msg.get("model"),msg.get("thinkingLevel")) == (*PROFILE["model"].split("/"), PROFILE["thinkingLevel"]))


def install(renderer=trace_trial.render):
    trial.PROFILE = life.PROFILE = sample.PROFILE = PROFILE
    trial.history.transport_stub = empty_transport
    # The frozen entrypoint calls configure("luna"). Supply the profile before
    # sidecar imports and verify it in every consumer and every real response.
    with patch.dict(life.profiles.PROFILES, luna=PROFILE):
        run = trace_trial.install(420, renderer)
    import sidecar, observe
    for module in (run, sidecar, observe):
        require((module.PROVIDER,module.MODEL,module.LEVEL) == ("openai","gpt-6.3-astra","low"),"profile mismatch")
    require(run.PROFILE == sidecar.PROFILE == PROFILE, "provider mismatch")
    return run


if __name__=="__main__":
    if sys.argv[1:] != ["--preflight"]: raise SystemExit("Specify --preflight for one real Direct reply")
    life.profiles.preflight(install())
