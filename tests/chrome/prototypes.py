"""Window prototype order, descriptors and built-in identities."""

import json
from http.server import BaseHTTPRequestHandler

from . import fixture

PROBE = """(names => {
    const describe = (obj, ctor) => Reflect.ownKeys(obj).map(key => {
        const d = Object.getOwnPropertyDescriptor(obj, key);
        const fn = f => typeof f === "function" ? [f.name, f.length] : null;
        let detail = null;
        if (key === Symbol.unscopables)
            detail = [Object.getPrototypeOf(d.value) === null, Object.entries(d.value),
                      describe(d.value)];
        else if (key === Symbol.toStringTag) detail = d.value;
        else if (key === "constructor") detail = d.value === ctor;
        else if (key === Symbol.iterator || key === Symbol.asyncIterator)
            detail = [d.value === obj[d.value?.name], d.value === Array.prototype.values];
        else if (["entries", "keys", "values", "forEach"].includes(key))
            detail = d.value === Array.prototype[key];
        return [String(key), d.enumerable, d.configurable, d.writable,
                fn(d.value), fn(d.get), fn(d.set), detail];
    });
    const result = {};
    for (const name of names) {
        const ctor = Object.getOwnPropertyDescriptor(globalThis, name)?.value;
        if (!ctor) continue;
        const proto = ctor.prototype;
        const parent = proto && Object.getPrototypeOf(proto);
        result[name] = [parent && Object.getOwnPropertyDescriptor(parent, Symbol.toStringTag)?.value,
                        describe(ctor), proto && describe(proto, ctor)];
    }
    const wp = Object.getPrototypeOf(Window.prototype);
    result.WindowProperties = [Object.getPrototypeOf(wp) === EventTarget.prototype, null, describe(wp)];
    return JSON.stringify(result);
})"""


def reflection(names):
    # Read intrinsics once so this diagnostic doesn't flood the trace with global reads.
    return (
        "(({Object, Reflect, Symbol, String, Array, JSON, globalThis}) => "
        f"{PROBE}({json.dumps(names)}))(globalThis)"
    )


def capture(page, source):
    class Blank(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(b"<!doctype html>")

    with fixture.serve(Blank) as server:
        page.goto(fixture.origin(server) + "/")
        return json.loads(page.evaluate(source))
