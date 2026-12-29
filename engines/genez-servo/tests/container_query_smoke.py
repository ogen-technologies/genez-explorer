#!/usr/bin/env python3
"""Exercise a responsive search grid, nesting, CSSOM and resizes, without network."""
import argparse
import json
from pathlib import Path

from delta_smoke import evaluate, settle
from render_bench import Worker


HTML = """<!doctype html><meta charset=utf-8><style>
body { margin:0; background:#fffaf0; container-name:page; container-type:inline-size }
aside { position:fixed; width:64px; height:100vh; background:#bbb }
main { display:grid; grid-template-columns:14px repeat(12,minmax(0,1fr)) 14px; gap:2px }
article { grid-column:2/-2; height:80px; background:#468 }
section { container: card / inline-size; width:180px; padding:10px; border:2px solid }
small { display:block; height:12px; width:20px }
@container page (min-width:700px) {
 main { grid-template-columns:84px repeat(12,minmax(0,1fr)) 14px }
 section { width:240px }
}
@container page (min-width:1224px) {
 main { grid-template-columns:minmax(84px,1fr) repeat(20,36px) minmax(0,1fr) }
 article { grid-column:2/span 17 }
}
@container card (width >= 220px) { small { width:50cqw } }
</style><aside></aside><main><article></article></main><section><small></small></section>"""

MEASURE = """JSON.stringify(['article','small'].map(s=>{
 const b=document.querySelector(s).getBoundingClientRect();return [b.x,b.width]}))"""

# Physical positions and content-box widths also exercised in Brave.
CASES = [(1360, [[301, 644], [12, 120]]), (960, [[86, 858], [12, 120]]),
         (640, [[16, 608], [12, 20]]), (1360, [[301, 644], [12, 120]])]


def check(worker):
    worker.send("open", tab=1, url="https://layout.test/", html=HTML, width=1360, height=440)
    worker.wait(lambda e: e["event"] == "load" and e["status"] == "Complete")
    for step, (width, expected) in enumerate(CASES):
        if step:
            worker.send("resize", tab=1, width=width, height=440)
        settle(worker)
        result = json.loads(evaluate(worker, MEASURE)["value"]["String"])
        print(width, result, flush=True)
        assert result == expected, (width, result, expected)
    # Changing a container without resizing the viewport must invalidate queries too.
    evaluate(worker, "document.querySelector('section').style.width='210px'")
    settle(worker)
    assert json.loads(evaluate(worker, MEASURE)["value"]["String"])[1][1] == 20
    css = evaluate(worker, """JSON.stringify(Array.from(document.styleSheets[0].cssRules)
        .filter(rule=>rule instanceof CSSContainerRule)
        .map(rule=>[rule.containerName,rule.cssRules.length,rule.containerQuery,
                    rule.conditionText,rule.cssText]))""")
    rules = json.loads(css["value"]["String"])
    assert [r[:2] for r in rules] == [["page",2],["page",2],["card",1]], rules
    assert all(r[2] and r[3] and r[4].startswith("@container") for r in rules), rules
    print("PASS container query layout, resizing, CSSOM, nested content sizes")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    engine = Worker(args.binary.resolve(), "delta", "software")
    try:
        check(engine)
    finally:
        engine.close()
