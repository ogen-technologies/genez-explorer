#!/usr/bin/env python3
"""Use one small local tab to exercise history eviction without allocating 512 MiB."""

import argparse
from contextlib import closing
from pathlib import Path
from urllib.parse import urlsplit

from render_fixture import serve
from standard_network_smoke import FixtureHandler, ROOT, Worker


class Pages(FixtureHandler):
    def do_GET(self):
        self.server.record(self)
        path = urlsplit(self.path).path
        if path == "/first":
            self.reply("""<!doctype html><title>First</title>
                <form method="post" action="/posted"><button>Submit</button></form>""")
        elif path == "/second":
            self.reply("<!doctype html><title>Second</title>")
        else:
            self.reply(b"", status=404)


def document(worker, path, title):
    worker.history_document(path)
    worker.until(f"location.pathname === '{path}' && document.readyState === 'complete' "
                 f"&& document.title === '{title}'")


def check(worker, server):
    worker.wait(lambda e: e["event"] == "ready")
    worker.command("open", tab=1, url=server.origin + "/first", native_navigation=True,
                   width=480, height=320)
    document(worker, "/first", "First")
    worker.evaluate("(sessionStorage.setItem('test', 'alive'), window.marker = 1)")
    for hint in (True, True, False):
        token = worker.send("ping", compact_history=hint)
        worker.wait(lambda e: e["event"] == "pong" and e.get("id") == token)

    # A same-document change must keep the original global and session.
    worker.evaluate("(history.pushState({}, '', '/section'), true)")
    document(worker, "/section", "First")
    worker.command("back")
    document(worker, "/first", "First")
    assert worker.evaluate("window.marker") == 1
    assert len(server.requests("/first")) == 1

    # Unlike a same-document traversal, a discarded page must be fetched
    # again. The fixture uses no-store so we can count requests directly.
    worker.command("navigate", url=server.origin + "/second")
    document(worker, "/second", "Second")
    worker.command("back")
    document(worker, "/first", "First")
    assert len(server.requests("/first")) == 2
    assert worker.evaluate("typeof window.marker") == "undefined"
    assert worker.evaluate("sessionStorage.getItem('test')") == "alive"
    worker.command("forward")
    document(worker, "/second", "Second")
    assert len(server.requests("/second")) == 2
    worker.command("back")
    document(worker, "/first", "First")

    # A non-idempotent navigation is allowed exactly once, on explicit submit.
    worker.evaluate("(document.querySelector('button').click(), true)")
    document(worker, "/posted", "Form posted")
    assert len(server.requests("/posted", "POST")) == 1
    worker.command("navigate", url=server.origin + "/second")
    document(worker, "/second", "Second")
    worker.command("back")
    worker.history_document("/posted")
    worker.until("location.pathname === '/posted' && document.readyState === 'complete'")
    assert len(server.requests("/posted")) == 1
    worker.command("forward")
    document(worker, "/second", "Second")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", nargs="?", type=Path,
                        default=ROOT / ".tooling/servo-target/debug/genez-servo")
    args = parser.parse_args()
    with serve(handler=Pages) as server, closing(Worker(args.binary.resolve())) as worker:
        check(worker, server)
    print("PASS: history eviction, same-document state, session storage and no form replay")


if __name__ == "__main__":
    main()
