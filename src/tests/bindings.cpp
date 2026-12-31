#include "bridge/bindings.h"
#include "bridge/service_inputs.h"
#include <iostream>
#include <fstream>
#include <vector>
#include <stdexcept>
#include <chrono>
#include <thread>
#include "effects.h"
#include <engine_resources.h>

extern "C" bool bindings_resources(pyv8c::bridge::Session*, std::uint32_t,
                                   void (*)(void*, const EngineResourceCommand*), void*) noexcept;

namespace {
void Check(pyv8c::Realm& realm, std::string_view source, std::string_view expected="true") {
  const auto result = realm.Evaluate(source);
  if (result.status != pyv8c::Result::Ok || result.text != expected)
    throw std::runtime_error(std::string(source) + " -> " + result.text);
}

// Exercise the variadic conversion without registering a test-only Web API.
void ReadNodesOrStrings(const pyv8c::bridge::Info& info) {
  using namespace pyv8c::bridge;
  const auto ctx = info.GetIsolate()->GetCurrentContext();
  auto* state = static_cast<State*>(ctx->GetEmbedderData(State::kState).As<v8::External>()->Value(
      v8::kExternalPointerTypeTagDefault));
  constexpr Parameter params[] = {{Parameter::NodeOrText, Parameter::Variadic, absent, absent}};
  ServiceInputs args(params, info.Length());
  if (!args.Read(*state, info)) return;
  auto values = args.values();
  const bool valid = values.empty() ||
      (values.size() == 6 && values[0].tag == ServiceInput::Text && values[0].size == 1 &&
       values[0].data[0] == 'a' && values[1].tag == ServiceInput::Node &&
       values[1].payload == state->Unwrap(info[1].As<v8::Object>()) &&
       values[2].size == 0 && values[3].size == 4 && values[4].size == 9 &&
       values[5].size == 1 && values[5].data[0] == 'b');
  info.GetReturnValue().Set(valid);
}

void TestInterruptedFrame(pyv8c::Realm& realm, pyv8c::Bindings& bindings, v8::Isolate* vm) {
  v8::Isolate::Scope entered(vm);
  v8::Global<v8::Function> skipped;
  {
    v8::HandleScope handles(vm);
    auto ctx = realm.context();
    v8::Context::Scope scope(ctx);
    auto stop = v8::Function::New(ctx, [](const v8::FunctionCallbackInfo<v8::Value>& info) {
      info.GetIsolate()->TerminateExecution();
    }).ToLocalChecked();
    ctx->Global()->Set(ctx, v8::String::NewFromUtf8Literal(vm, "stopFrame"), stop).Check();
    Check(realm, R"JS((() => {
      globalThis.frameLog = '';
      requestAnimationFrame(() => {
        requestAnimationFrame(() => frameLog += 'next');
        stopFrame();
        for (;;) {}
      });
      requestAnimationFrame(globalThis.skipped = () => frameLog += 'skipped');
      return true;
    })())JS");
    auto cb = ctx->Global()->Get(ctx, v8::String::NewFromUtf8Literal(vm, "skipped")).ToLocalChecked();
    skipped.Reset(vm, cb.As<v8::Function>());
    skipped.SetWeak();
    Check(realm, "delete globalThis.skipped");
  }
  auto run = [&] {
    const auto wait = bindings.TaskWait(realm);
    if (wait > 1000000000) throw std::runtime_error("expected a pending frame");
    std::this_thread::sleep_for(std::chrono::nanoseconds(wait));
    return bindings.RunTask(realm).status;
  };
  if (run() != pyv8c::Result::Terminated) throw std::runtime_error("frame did not terminate");
  vm->CancelTerminateExecution();
  vm->LowMemoryNotification();
  if (!skipped.IsEmpty()) throw std::runtime_error("aborted frame retained callback");
  if (run() != pyv8c::Result::Ok) throw std::runtime_error("frame did not recover");
  Check(realm, "frameLog === 'next' && delete globalThis.stopFrame");
}

// The only JS root changes from a foreign descendant to a static list to
// nothing. The original wrapper and its listener must survive precisely until
// the final edge is dropped, without waiting for either Realm to close.
void TestAdoptionAndGc(pyv8c::Realm& a, pyv8c::Realm& b, v8::Isolate* vm) {
  v8::Isolate::Scope entered(vm);
  auto watch = [&](const char* name) {
    v8::HandleScope handles(vm);
    auto ctx = b.context();
    v8::Context::Scope scope(ctx);
    auto key = v8::String::NewFromUtf8(vm, name).ToLocalChecked();
    auto value = ctx->Global()->Get(ctx, key).ToLocalChecked();
    if (!value->IsObject()) throw std::runtime_error("missing GC probe");
    v8::Global<v8::Object> weak(vm, value.As<v8::Object>());
    weak.SetWeak();
    return weak;
  };
  // A retained Window outlives removal, but the live Context registry must
  // not root a detached child after the last JS reference disappears.
  Check(b, R"JS((() => {
    const frame = document.body.appendChild(document.createElement('iframe'));
    const child = globalThis.savedChild = frame.contentWindow;
    if (child !== frames[0] || child.document !== frame.contentDocument ||
        child.parent !== window || child.frameElement !== frame) return false;
    frame.remove();
    return frame.contentWindow === null && child.closed && frames.length === 0;
  })())JS");
  auto saved = watch("savedChild");
  Check(b, "delete globalThis.savedChild");
  vm->LowMemoryNotification();
  if (!saved.IsEmpty()) throw std::runtime_error("Detached Realm retained a Window");
  Check(b, R"JS((() => {
    const frame = document.createElement('iframe');
    frame.setAttribute('sandbox', '');
    document.body.appendChild(frame);
    const child = frame.contentWindow, loc = child.location;
    const denied = fn => {
      try { fn(); } catch (e) { return e instanceof DOMException && e.name === 'SecurityError'; }
      return false;
    };
    const ok = child.parent === window && child.top === window && child.self === child &&
      child.postMessage === child.postMessage && child.location === loc &&
      denied(() => child.document) && denied(() => loc.href) &&
      denied(() => Reflect.deleteProperty(child, 'top')) &&
      denied(() => Object.getOwnPropertyDescriptor(window, 'document').get.call(child));
    frame.remove();
    return ok && child.closed;
  })())JS");
  // A foreign URL retains its live list. A cloned file belongs to the
  // receiving Realm, without rooting the source wrapper or the foreign URL.
  Check(b, R"JS((() => {
    const url = globalThis.sourceURL = new foreignDOM.URL('https://example.test/?q=1');
    const get = Object.getOwnPropertyDescriptor(URL.prototype, 'searchParams').get;
    const params = globalThis.query = get.call(url);
    const source = globalThis.sourceFile = new foreignDOM.File(['abc'], 'f');
    const clone = globalThis.receivedFile = structuredClone(source);
    return params === url.searchParams && params instanceof foreignDOM.URLSearchParams &&
           !(params instanceof URLSearchParams) && clone instanceof File && !(clone instanceof foreignDOM.File);
  })())JS");
  auto sourceURL = watch("sourceURL"), sourceFile = watch("sourceFile");
  Check(b, "delete globalThis.sourceURL && delete globalThis.sourceFile");
  vm->LowMemoryNotification();
  if (!sourceURL.IsEmpty() || !sourceFile.IsEmpty()) throw std::runtime_error("data object retained its source");
  Check(b, "query.append('n', '2'); String(query) === 'q=1&n=2' && receivedFile.size === 3 && "
           "delete globalThis.query && delete globalThis.receivedFile");
  // A delivered static list may be the only remaining edge to a removed
  // foreign node. Registration alone must not keep an unreachable tree alive.
  Check(b, R"JS((() => {
    const root = foreignDOM.document.createElement('section');
    const leaf = root.appendChild(foreignDOM.document.createElement('i'));
    globalThis.watched = leaf;
    const observer = new MutationObserver(records => { globalThis.removal = records[0]; });
    observer.observe(root, {childList:true});
    leaf.remove();
    return true;
  })())JS");
  auto watched = watch("watched"), removal = watch("removal");
  Check(b, "removal instanceof MutationRecord && removal.removedNodes instanceof NodeList && "
           "removal.removedNodes[0] === watched && delete globalThis.watched");
  vm->LowMemoryNotification();
  if (watched.IsEmpty()) throw std::runtime_error("queued record lost its removed node");
  Check(b, "removal.removedNodes[0] instanceof foreignDOM.Element && delete globalThis.removal");
  vm->LowMemoryNotification();
  if (!watched.IsEmpty() || !removal.IsEmpty()) throw std::runtime_error("observer leaked a record");
  Check(b, R"JS((() => {
    const doc = globalThis.extraDoc = foreignDOM.document.implementation.createHTMLDocument();
    const all = globalThis.extraAll = Object.getOwnPropertyDescriptor(Document.prototype, 'all').get.call(doc);
    all.extra = 17;
    return all === doc.all && all instanceof foreignDOM.HTMLAllCollection &&
           !(all instanceof HTMLAllCollection) && all(0) === doc.documentElement &&
           HTMLAllCollection.prototype.item.call(all, 0) === all[0];
  })())JS");
  auto all = watch("extraAll");
  Check(b, "delete globalThis.extraAll");
  vm->LowMemoryNotification();
  Check(b, "extraDoc.all.extra === 17 && delete globalThis.extraDoc");
  vm->LowMemoryNotification();
  if (!all.IsEmpty()) throw std::runtime_error("unreachable document retained its collection");
  Check(a, R"JS((() => {
    const parent = document.body.appendChild(document.createElement('section'));
    const child = parent.appendChild(document.createElement('span'));
    child.id = 'retained';
    child.extra = 23;
    parent.ticks = 0;
    parent.addEventListener('tick', function () { this.ticks++; });
    foreignDOM.live = parent.children;
    foreignDOM.list = parent.querySelectorAll('span');
    return foreignDOM.list[0] === child;
  })())JS");
  Check(b, R"JS((() => {
    const {live, list} = foreignDOM, child = list[0], parent = child.parentNode;
    const invalid = run => { try { run(); } catch (e) { return e instanceof TypeError; } };
    if (!invalid(() => NodeList.prototype.item.call(live, 0)) ||
        !invalid(() => HTMLCollection.prototype.namedItem.call(list, 'retained')) ||
        !invalid(() => Node.prototype.appendChild.call({}, child))) return false;
    if (document.adoptNode(parent) !== parent || document.body.appendChild(parent) !== parent ||
        parent.ownerDocument !== document || child.ownerDocument !== document ||
        foreignDOM.document.contains(child) || document.getElementById('retained') !== child ||
        !(child instanceof foreignDOM.Element) || child instanceof Element ||
        parent.children !== live || live.retained !== child ||
        NodeList.prototype.item.call(list, 0) !== child ||
        HTMLCollection.prototype.item.call(live, 0) !== child) return false;
    parent.remove();
    delete foreignDOM.live;
    delete foreignDOM.list;
    globalThis.parentProbe = parent;
    globalThis.retainedLeaf = child;
    return true;
  })())JS");
  auto parent = watch("parentProbe"), child = watch("retainedLeaf");
  Check(b, "delete globalThis.parentProbe");
  vm->LowMemoryNotification();
  Check(b, R"JS((() => {
    const parent = retainedLeaf.parentNode;
    parent.dispatchEvent(new Event('tick'));
    globalThis.retainedList = Element.prototype.querySelectorAll.call(parent, 'span');
    return parent.ticks === 1 && retainedLeaf.extra === 23 && retainedList[0] === retainedLeaf &&
           retainedList instanceof foreignDOM.NodeList && delete globalThis.retainedLeaf;
  })())JS");
  auto list = watch("retainedList");
  vm->LowMemoryNotification();
  Check(b, "retainedList[0].extra === 23 && retainedList[0].parentNode.ticks === 1");
  if (parent.IsEmpty() || child.IsEmpty()) throw std::runtime_error("lost a detached node wrapper");
  Check(b, "delete globalThis.retainedList");
  vm->LowMemoryNotification();
  if (!list.IsEmpty() || !child.IsEmpty() || !parent.IsEmpty())
    throw std::runtime_error("detached subtree or static collection has a native strong root");

  // The live declaration keeps its node alive, but the bidirectional
  // [SameObject] edge must not become a native root after both go away.
  Check(b, R"JS((() => {
    const node = globalThis.styledNode = document.createElement('div');
    globalThis.savedStyle = node.style;
    node.style.width = '13px';
    return savedStyle === node.style;
  })())JS");
  auto styled = watch("styledNode"), style = watch("savedStyle");
  Check(b, "delete globalThis.styledNode");
  vm->LowMemoryNotification();
  if (styled.IsEmpty()) throw std::runtime_error("live declaration lost its element");
  Check(b, "savedStyle.width === '13px' && delete globalThis.savedStyle");
  vm->LowMemoryNotification();
  if (!styled.IsEmpty() || !style.IsEmpty()) throw std::runtime_error("detached style retained");

  // Only the list survives between calls. Reattaching one member must not
  // release the other disconnected components during the snapshot update.
  Check(b, R"JS((() => {
    const p = document.createElement('div');
    for (let i = 0; i < 64; ++i) p.appendChild(document.createElement('i')).index = i;
    globalThis.saved = p.querySelectorAll('i');
    globalThis.overlap = p.querySelectorAll('i');
    globalThis.tail = saved[63];
    p.replaceChildren();
    return !p.firstChild;
  })())JS");
  auto tail = watch("tail");
  Check(b, "delete globalThis.tail");
  vm->LowMemoryNotification();
  Check(b, "document.body.appendChild(saved[0]) === saved[0]");
  vm->LowMemoryNotification();
  Check(b, "Array.from(saved).every((n, i) => n === overlap[i] && n.index === i && n.isConnected === (i === 0))");
  Check(b, "saved[0].appendChild(saved[1]); saved[0].remove(); delete globalThis.saved");
  vm->LowMemoryNotification();
  Check(b, "overlap[1].parentNode === overlap[0] && overlap[1].remove() === undefined");
  vm->LowMemoryNotification();
  Check(b, "Array.from(overlap).every((n, i) => n.index === i && !n.parentNode) && delete globalThis.overlap");
  vm->LowMemoryNotification();
  if (!tail.IsEmpty()) throw std::runtime_error("static list leaked a removed root");

  // A live context retains its canvas. The backing allocation is charged
  // exactly once and is returned on either resize or collection of the cycle.
  auto external = [vm] {
    return v8::ExternalMemoryAccounter::GetTotalAmountOfExternalAllocatedMemoryForTesting(vm);
  };
  Check(b, R"JS((() => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 512;
    globalThis.brush = canvas.getContext('2d');
    return brush.canvas === canvas;
  })())JS");
  vm->LowMemoryNotification();
  const auto before = external();
  Check(b, "brush.fillRect(0,0,1,1); brush.fillRect(1,1,1,1); true");
  if (external() != before + 512 * 512 * 4) throw std::runtime_error("invalid external allocation");
  Check(b, "brush.canvas.width = 512; true");
  if (external() != before) throw std::runtime_error("resize retained canvas allocation");
  Check(b, "brush.fillRect(0,0,1,1); delete globalThis.brush");
  vm->LowMemoryNotification();
  if (external() > before) throw std::runtime_error("GC retained canvas allocation");
}

void TestNodeRealms(pyv8c::Bindings& bindings, pyv8c::Realm& a, pyv8c::Realm& b, v8::Isolate* vm) {
  // Both bodies have node number 3, but each mount owns a separate tree.
  constexpr auto snapshot = R"({
    "nodes":[
      {"kind":9,"name":"#document","parent":null,"children":[1],"attrs":[],"text":""},
      {"kind":1,"name":"html","parent":0,"children":[2,3],"attrs":[],"text":""},
      {"kind":1,"name":"head","parent":1,"children":[],"attrs":[],"text":""},
      {"kind":1,"name":"body","parent":1,"children":[],"attrs":[],"text":""}
    ],"html":1,"head":2,"body":3,"url":"about:blank","initial":true
  })";
  {
    v8::Isolate::Scope entered(vm);
    v8::HandleScope handles(vm);
    v8::Context::Scope first(a.context());
    bindings.Mount(a.context(), snapshot);
    auto convert = v8::Function::New(a.context(), ReadNodesOrStrings).ToLocalChecked();
    a.context()->Global()->Set(a.context(), v8::String::NewFromUtf8Literal(vm, "convert"), convert).Check();
    Check(a, R"JS(convert() && convert('a', document.body, '', null, undefined,
                  {toString() { return document.contains(document.body) ? 'b' : ''; }}))JS");
    Check(a, "globalThis.foreignDOM = {document, Node, Element, DOMException, NodeList, HTMLAllCollection, URL, URLSearchParams, File}; true");
    auto key = v8::String::NewFromUtf8Literal(vm, "foreignDOM");
    auto foreign = a.context()->Global()->Get(a.context(), key).ToLocalChecked();
    v8::Context::Scope second(b.context());
    bindings.Mount(b.context(), snapshot);
    b.context()->Global()->Set(b.context(), key, foreign).Check();
  }
  Check(b, R"JS((() => {
    const {isSameNode, contains, getRootNode} = foreignDOM.Node.prototype;
    const body = document.body, other = foreignDOM.document.body;
    const root = getRootNode.call(body);
    return isSameNode.call(body, document.body) && !isSameNode.call(body, other) &&
      contains.call(document, body) && !contains.call(document, other) &&
      root === document && root instanceof Document && !(root instanceof foreignDOM.Node) &&
      Node.prototype.getRootNode.call(other) === foreignDOM.document;
  })())JS");
  Check(b, R"JS((() => {
    try { foreignDOM.Element.prototype.setAttribute.call(document.body, 'bad name', 'x'); }
    catch (e) {
      return e.name === 'InvalidCharacterError' && e instanceof foreignDOM.DOMException &&
        !(e instanceof DOMException);
    }
    return false;
  })())JS");
}

// Use V8's real-property query to prove an existence probe does not force the
// deferred constructor. Reuse the same templates across two independent Realms.
void TestProbes(pyv8c::Engine& engine, pyv8c::Agent& agent, const std::vector<uint8_t>& bytes) {
  pyv8c::Bindings deep(engine, bytes);
  constexpr auto config =
      R"({"op":"configure","mode":"deep","enabled":true,"max_string_length":80})";
  if (!deep.Trace(config, [](void*, const char*, size_t) {}, nullptr))
    throw std::runtime_error("deep trace configuration failed");
  pyv8c::Realm a(agent, deep.installer()), b(agent, deep.installer());
  auto* vm = engine.isolate();
  v8::Isolate::Scope entered(vm);
  v8::HandleScope handles(vm);
  auto key = v8::String::NewFromUtf8Literal(vm, "DOMMatrix");
  auto lazy = [&](pyv8c::Realm& realm) {
    auto ctx = realm.context();
    v8::Context::Scope scope(ctx);
    return ctx->Global()->HasRealNamedCallbackProperty(ctx, key).FromJust();
  };
  Check(a, "'DOMMatrix' in window");
  if (!lazy(a)) throw std::runtime_error("deep query eagerly resolved DOMMatrix");
  Check(a, "typeof DOMMatrix === 'function'");
  if (lazy(a) || !lazy(b)) throw std::runtime_error("lazy installation crossed Realms");
  Check(b, R"JS((() => {
    delete globalThis.MessagePort;
    globalThis.AbortSignal = 123;
    const port = new MessageChannel().port1, signal = new AbortController().signal;
    return !('MessagePort' in globalThis) && AbortSignal === 123 &&
           Object.getPrototypeOf(port).constructor.name === 'MessagePort' &&
           Object.getPrototypeOf(signal).constructor.name === 'AbortSignal' && !signal.aborted;
  })())JS");
  Check(a, "typeof MessagePort === 'function' && typeof AbortSignal === 'function'");
  auto name = v8::String::NewFromUtf8Literal(vm, "shared");
  Check(a, "globalThis.shared = new DOMRect(3); true");
  {
    v8::Context::Scope first(a.context());
    auto rect = a.context()->Global()->Get(a.context(), name).ToLocalChecked();
    v8::Context::Scope second(b.context());
    b.context()->Global()->Set(b.context(), name, rect).Check();
  }
  Check(b, "shared.extra = 9; 'x' in shared && shared.x === 3 && !(shared instanceof DOMRect)");
  Check(a, "Object.getOwnPropertyDescriptor(shared, 'extra').value === 9");
  TestGc(a, deep, vm);
}
}
int main(int argc, char** argv) {
  if (argc != 3) return 2;
  try {
    pyv8c::Platform platform(argv[1]);
    pyv8c::Engine engine(platform.Acquire());
    pyv8c::Agent agent(engine);
    std::ifstream input(argv[2],std::ios::binary);
    std::vector<uint8_t> bytes(std::istreambuf_iterator<char>{input},{});
    pyv8c::Bindings bindings(engine,bytes);
    pyv8c::Realm a(agent,bindings.installer()), b(agent,bindings.installer());
    Check(a,"1+1","2");
    Check(a,R"JS((() => {
      const base = HTMLElement;
      globalThis.HTMLElement = null;
      const ctor = Object.getOwnPropertyDescriptor(globalThis, 'HTMLDivElement').value;
      ctor.prototype.marker = 1;
      return ctor === HTMLDivElement && Object.getPrototypeOf(ctor) === base &&
        Object.getPrototypeOf(ctor.prototype) === base.prototype;
    })())JS");
    Check(b,"typeof HTMLElement === 'function' && HTMLDivElement.prototype.marker === undefined");
    Check(a,"window","[object Window]");
    Check(a,"window === globalThis && self === frames && window instanceof Window");
    Check(a,"Object.getPrototypeOf(DOMRect) === DOMRectReadOnly && !Object.getOwnPropertyDescriptor(DOMPoint,'prototype').writable");
    Check(a,R"JS(
      const seen = [];
      const rect = DOMRect.fromRect(new Proxy({x: 4, width: -3},{get(t,k){seen.push(k);return t[k]}}));
      seen.join() === 'height,width,x,y' && rect instanceof DOMRect && rect instanceof DOMRectReadOnly && rect.left === 1
    )JS");
    Check(a,"rect.x = 6; rect.toJSON().left === 3 && rect.right === 6");
    Check(a,"const p = DOMPoint.fromPoint({y:5});p.z=Infinity; p.z===Infinity && p.y===5 && p.w===1 && new DOMPoint().w===1");
    Check(a,R"JS((()=>{try {Object.getOwnPropertyDescriptor(DOMPointReadOnly.prototype,'x').get.call(rect)}catch(e){return e instanceof TypeError}})())JS");
    Check(a,R"JS((()=>{try {DOMPoint.fromPoint({get w(){throw 42}})}catch(e){return e===42}})())JS");
    {
      auto* vm=engine.isolate();
      v8::Isolate::Scope entered(vm);
      v8::HandleScope handles(vm);
      v8::Context::Scope scope(a.context());
      auto key=v8::String::NewFromUtf8Literal(vm,"borrowed");
      Check(a,"globalThis.borrowed=rect; true");
      auto rect=a.context()->Global()->Get(a.context(),key).ToLocalChecked();
      v8::Context::Scope second(b.context());
      b.context()->Global()->Set(b.context(),key,rect).Check();
    }
    Check(b,"!(borrowed instanceof DOMRect) && Object.getOwnPropertyDescriptor(DOMRectReadOnly.prototype,'left').get.call(borrowed)===3");
    Check(b,"borrowed.x=12; true");
    Check(a,"rect.left===9");
    TestNodeRealms(bindings, a, b, engine.isolate());
    TestAdoptionAndGc(a, b, engine.isolate());
    Check(a,"Number.isNaN(p.matrixTransform().y) && p.matrixTransform().z === Infinity && p.y === 5 && document.exitPointerLock() === undefined");
    Check(a,R"JS((() => {
      try { Document.prototype.exitPointerLock.call({}); }
      catch (e) { return e instanceof TypeError; }
      return false;
    })())JS");
    if(bindings.Diagnostics(true) != R"({"Document.exitPointerLock.method":1})" || bindings.Diagnostics(false)!="{}")
      throw std::runtime_error("unexpected placeholder diagnostics");
    Check(a, R"JS((() => {
      const audio = new AudioContext();
      let called = false;
      audio.addEventListener('test', () => { called = true; });
      audio.dispatchEvent(new Event('test'));
      audio.onerror = () => {};
      return audio instanceof AudioContext && audio instanceof EventTarget && called &&
        audio.onerror === undefined && audio.baseLatency === undefined &&
        CSS.supports('display', 'grid') === true && CSS.supports('display', 'bogus') === false;
    })())JS");
    TestTimers(agent, bindings, a);
    TestEffects(bindings, a);
    TestDetachedPromise(agent,bindings,b);
    {
      Check(a, R"JS((() => {
        window.__modDone = false;
        window.__modResult = null;
        import('data:text/javascript,export const v = 41; export const metaUrl = import.meta.url; export const resolved = import.meta.resolve("data:text/javascript,export default 1;");')
          .then(m => { window.__modResult = m.v + '|' + m.metaUrl + '|' + m.resolved; window.__modDone = true; });
        return true;
      })())JS");
      for (int i = 0; i < 16; ++i) {
        if (bindings.TaskWait(a) == 0) {
          auto res = bindings.RunTask(a);
          if (res.status != pyv8c::Result::Ok) throw std::runtime_error("module task failed: " + res.text);
        } else {
          break;
        }
      }
      Check(a, "window.__modDone === true && window.__modResult === '41|data:text/javascript,export const v = 41; export const metaUrl = import.meta.url; export const resolved = import.meta.resolve(\"data:text/javascript,export default 1;\");|data:text/javascript,export default 1;'");
      Check(a, "HTMLScriptElement.supports('classic') && HTMLScriptElement.supports('module') && HTMLScriptElement.supports('importmap') && !HTMLScriptElement.supports('MODULE')");
    }
    {
      Check(a, R"JS((() => {
        window.__foLog = [];
        window.__foErr = 0;
        const onErr = e => { window.__foErr++; e.preventDefault(); };
        window.addEventListener('error', onErr);
        const box = document.createElement('div');
        box.style.cssText = 'width:100px;height:50px;padding:10px;border:5px solid black;box-sizing:content-box;';
        document.body.appendChild(box);
        let id2;
        const id1 = requestAnimationFrame(function (ts) {
          window.__foLog.push('raf1:' + (this === window) + ':' + (typeof ts === 'number'));
          cancelAnimationFrame(id2);
          box.style.width = '140px';
          requestAnimationFrame(() => { window.__foLog.push('raf2'); });
        });
        id2 = webkitRequestAnimationFrame(() => window.__foLog.push('cancelled'));
        requestAnimationFrame(() => { window.__foLog.push('throw'); throw new Error('raf fail'); });
        requestAnimationFrame(() => { window.__foLog.push('after'); });
        const ro = new ResizeObserver(function (entries, obs) {
          const e = entries[0];
          window.__foLog.push('ro:' + (this === obs) + ':' + e.contentRect.width + ':' + Object.isFrozen(e.contentBoxSize) + ':' + (e.borderBoxSize[0].inlineSize));
          ro.disconnect();
        });
        ro.observe(box);
        const io = new IntersectionObserver(function (entries, obs) {
          const e = entries[0];
          window.__foLog.push('io:' + (this === obs) + ':' + e.isIntersecting + ':' + Object.isFrozen(io.thresholds));
          io.disconnect();
        }, { rootMargin: '10px', threshold: [0.5, 0] });
        io.observe(box);
        window.__foCleanup = () => window.removeEventListener('error', onErr);
        return id1 > 0 && io.rootMargin === '10px 10px 10px 10px' && io.thresholds.length === 2;
      })())JS");
      for (int i = 0; i < 4; ++i) {
        auto wait = bindings.TaskWait(a);
        if (wait == UINT64_MAX) break;
        if (wait > 0 && wait < UINT64_MAX - 10) {
          auto deadline = std::chrono::steady_clock::now() + std::chrono::nanoseconds(wait);
          while (std::chrono::steady_clock::now() < deadline) {}
        }
        bindings.RunTask(a);
      }
      Check(a, R"JS((() => {
        window.__foCleanup();
        return window.__foErr === 1 &&
          window.__foLog.join('|') === 'raf1:true:true|throw|after|ro:true:140:true:170|io:true:true:true|raf2';
      })())JS");
    }
    TestInterruptedFrame(a, bindings, engine.isolate());
    {
      Check(a, R"JS((() => {
        const p0 = new PopStateEvent('popstate');
        const obj = { k: 1 };
        const p1 = new PopStateEvent('popstate', { state: obj, bubbles: true, cancelable: true, hasUAVisualTransition: true });
        const h0 = new HashChangeEvent('hashchange');
        const h1 = new HashChangeEvent('hashchange', { oldURL: 'http://a', newURL: 'http://b', bubbles: true });
        if (p0.state !== null || p0.hasUAVisualTransition !== false || p1.state !== obj || !p1.bubbles || !p1.hasUAVisualTransition) return false;
        if (h0.oldURL !== '' || h0.newURL !== '' || h1.oldURL !== 'http://a' || h1.newURL !== 'http://b' || !h1.bubbles) return false;
        const fn = () => {};
        document.body.onpopstate = fn;
        const reflected = window.onpopstate === fn;
        window.onpopstate = null;
        if (!reflected || document.body.onpopstate !== null) return false;
        window.__hLog = [];
        window.addEventListener('popstate', e => window.__hLog.push('pop:' + JSON.stringify(e.state) + ':' + (e.state === history.state) + ':' + location.hash));
        window.addEventListener('hashchange', e => window.__hLog.push('hash:' + e.oldURL.split('#')[1] + '->' + e.newURL.split('#')[1]));
        history.pushState({ n: 1 }, '', '#one');
        history.pushState({ n: 2 }, '', '#two');
        if (history.length !== 3 || history.state !== history.state || history.state.n !== 2) return false;
        history.back();
        if (location.hash !== '#two') return false;
        location.hash = 'three';
        if (window.__hLog.length !== 1 || window.__hLog[0] !== 'pop:null:true:#three') return false;
        return true;
      })())JS");
      std::vector<std::string> synced_urls;
      for (int i = 0; i < 16; ++i) {
        auto wait = bindings.TaskWait(a);
        if (wait == UINT64_MAX - 1) {
          bindings_resources(
              bindings.session(), a.id(),
              [](void* data, const EngineResourceCommand* cmd) {
                if (cmd && cmd->kind == 8) {
                  static_cast<std::vector<std::string>*>(data)->emplace_back(
                      reinterpret_cast<const char*>(cmd->url.data), cmd->url.len);
                }
              },
              &synced_urls);
          continue;
        }
        if (wait == 0) {
          auto res = bindings.RunTask(a);
          if (res.status != pyv8c::Result::Ok) throw std::runtime_error("history task failed: " + res.text);
        } else {
          break;
        }
      }
      if (synced_urls.size() != 4 || !synced_urls.back().ends_with("#two"))
        throw std::runtime_error("unexpected synced URLs count=" + std::to_string(synced_urls.size()));
      Check(a, "window.__hLog.length === 4 && window.__hLog[1] === 'pop:{\"n\":2}:true:#two' && window.__hLog[2] === 'hash:three->two' && window.__hLog[3] === 'hash:two->three'");
    }
    // KeyboardEvent, WheelEvent, InputEvent, PromiseRejectionEvent & rejection lifecycle.
    {
      Check(a, R"JS((() => {
        const k = new KeyboardEvent('keydown', { key: 'a', code: 'KeyA', location: 1, ctrlKey: true, shiftKey: true, keyCode: 65, charCode: 97, modifierCapsLock: true, repeat: true, isComposing: true });
        if (k.key !== 'a' || k.code !== 'KeyA' || k.location !== 1 || !k.ctrlKey || !k.shiftKey || !k.repeat || !k.isComposing || k.keyCode !== 65 || k.charCode !== 97 || k.which !== 65 || !k.getModifierState('CapsLock')) return false;
        const ki = new KeyboardEvent('keydown');
        ki.initKeyboardEvent('keyup', true, true, window, 'U+0041', 2, true, false, true, false);
        if (ki.type !== 'keyup' || !ki.bubbles || !ki.cancelable || ki.view !== window || ki.location !== 2 || !ki.ctrlKey || !ki.shiftKey) return false;
        const w = new WheelEvent('wheel', { deltaX: 50, deltaY: -80, deltaZ: 2, deltaMode: 1 });
        if (w.deltaX !== 50 || w.deltaY !== -80 || w.deltaZ !== 2 || w.deltaMode !== 1 || w.wheelDeltaX !== 50 || w.wheelDeltaY !== -80 || w.wheelDelta !== -80) return false;
        const i0 = new InputEvent('input');
        const i1 = new InputEvent('beforeinput', { data: 'x', inputType: 'insertText', isComposing: true });
        if (i0.data !== null || i0.inputType !== '' || i0.isComposing !== false || i0.getTargetRanges().length !== 0) return false;
        if (i1.data !== 'x' || i1.inputType !== 'insertText' || !i1.isComposing) return false;
        const pOk = Promise.resolve(1);
        const pr = new PromiseRejectionEvent('unhandledrejection', { promise: pOk, reason: 'r' });
        if (pr.promise !== pOk || pr.reason !== 'r' || pr.isTrusted !== false) return false;
        window.__prLog = [];
        window.__prPrev = null;
        window.addEventListener('unhandledrejection', e => {
          window.__prLog.push('u:' + e.reason + ':' + e.cancelable + ':' + e.isTrusted);
          if (e.reason === 'catch-inside') e.promise.catch(() => {});
        });
        window.addEventListener('rejectionhandled', e => {
          window.__prLog.push('h:' + e.reason + ':' + e.cancelable + ':' + e.isTrusted);
        });
        window.onunhandledrejection = e => {
          if (e.reason === 'ret-false') return false;
        };
        window.addEventListener('unhandledrejection', e => {
          if (e.reason === 'ret-false') window.__prPrev = e.defaultPrevented;
        });
        Promise.reject('imm').catch(() => {});
        const pm = Promise.reject('micro');
        queueMicrotask(() => pm.catch(() => {}));
        window.__pLater = Promise.reject('later');
        Promise.reject('catch-inside');
        Promise.reject('ret-false');
        return true;
      })())JS");
      auto drain_tasks = [&]() {
        for (int i = 0; i < 16; ++i) {
          auto wait = bindings.TaskWait(a);
          if (wait == 0) {
            auto res = bindings.RunTask(a);
            if (res.status != pyv8c::Result::Ok) throw std::runtime_error("rejection task failed: " + res.text);
          } else {
            break;
          }
        }
      };
      drain_tasks();
      Check(a, "window.__prPrev === true && window.__prLog.join(',') === 'u:later:true:true,u:catch-inside:true:true,u:ret-false:true:true'");
      Check(a, "window.__pLater.catch(() => {}), true");
      drain_tasks();
      Check(a, "window.__prLog.length === 4 && window.__prLog[3] === 'h:later:false:true'");
    }
    // CloseEvent & WebSocket validation, close clamping, and WS_CONNECT resource emission.
    {
      Check(a, R"JS((() => {
        const c0 = new CloseEvent('close');
        if (c0.wasClean !== false || c0.code !== 0 || c0.reason !== '' || c0.bubbles !== false || c0.cancelable !== false || c0.composed !== false || c0.isTrusted !== false) return false;
        const c1 = new CloseEvent('close', { wasClean: true, code: 70000, reason: 'bye', bubbles: true });
        if (c1.wasClean !== true || c1.code !== 4464 || c1.reason !== 'bye' || c1.bubbles !== true) return false;
        const errName = fn => { try { fn(); return 'ok'; } catch (e) { return e.name; } };
        if (errName(() => new WebSocket()) !== 'TypeError') return false;
        if (errName(() => new WebSocket('http://[bad')) !== 'SyntaxError') return false;
        if (errName(() => new WebSocket('ftp://example.com/')) !== 'SyntaxError') return false;
        if (errName(() => new WebSocket('ws://example.com/a#')) !== 'SyntaxError') return false;
        if (errName(() => new WebSocket('ws://example.com/', ['dup', 'dup'])) !== 'SyntaxError') return false;
        if (errName(() => new WebSocket('ws://example.com/', [''])) !== 'SyntaxError') return false;
        if (errName(() => new WebSocket('ws://example.com/', ['a b'])) !== 'SyntaxError') return false;
        if (WebSocket.CONNECTING !== 0 || WebSocket.OPEN !== 1 || WebSocket.CLOSING !== 2 || WebSocket.CLOSED !== 3) return false;
        const ws = new WebSocket('ws://127.0.0.1:9001/chat', ['p1', 'p2']);
        if (ws.url !== 'ws://127.0.0.1:9001/chat' || ws.readyState !== 0 || ws.protocol !== '' || ws.extensions !== '' || ws.bufferedAmount !== 0 || ws.binaryType !== 'blob') return false;
        ws.binaryType = 'invalid';
        if (ws.binaryType !== 'blob') return false;
        ws.binaryType = 'arraybuffer';
        if (ws.binaryType !== 'arraybuffer') return false;
        if (errName(() => ws.send('early')) !== 'InvalidStateError') return false;
        if (errName(() => ws.close(-1)) !== 'InvalidAccessError') return false;
        if (errName(() => ws.close(1001, 'x'.repeat(130))) !== 'InvalidAccessError') return false;
        if (errName(() => ws.close(1000, 'a'.repeat(124))) !== 'SyntaxError') return false;
        return true;
      })())JS");
      struct WsCmd {
        std::uint32_t kind = 0;
        std::string url;
        std::vector<std::string> protos;
      };
      std::vector<WsCmd> cmds;
      bindings_resources(
          bindings.session(), a.id(),
          [](void* data, const EngineResourceCommand* cmd) {
            if (cmd && cmd->kind == 9) {
              WsCmd item;
              item.kind = cmd->kind;
              item.url.assign(reinterpret_cast<const char*>(cmd->url.data), cmd->url.len);
              for (std::size_t i = 0; i < cmd->headers_len; ++i) {
                const auto& h = cmd->headers[i];
                item.protos.emplace_back(reinterpret_cast<const char*>(h.value.data), h.value.len);
              }
              static_cast<std::vector<WsCmd>*>(data)->push_back(std::move(item));
            }
          },
          &cmds);
      if (cmds.size() != 1 || cmds[0].url != "http://127.0.0.1:9001/chat" ||
          cmds[0].protos.size() != 2 || cmds[0].protos[0] != "p1" || cmds[0].protos[1] != "p2")
        throw std::runtime_error("unexpected WS_CONNECT command emitted");
    }
    // EventSource constants, validation, SSE_CONNECT/cancel, and Module Worker WORKER_MODULE emission.
    {
      Check(a, R"JS((() => {
        const errName = fn => { try { fn(); return 'ok'; } catch (e) { return e.name; } };
        if (EventSource.CONNECTING !== 0 || EventSource.OPEN !== 1 || EventSource.CLOSED !== 2) return false;
        if (EventSource.prototype.CONNECTING !== 0 || EventSource.prototype.OPEN !== 1 || EventSource.prototype.CLOSED !== 2) return false;
        if (errName(() => new EventSource()) !== 'TypeError') return false;
        if (errName(() => new EventSource('http://[bad')) !== 'SyntaxError') return false;
        const es = new EventSource('http://127.0.0.1:9002/sse#frag', { withCredentials: true });
        if (es.url !== 'http://127.0.0.1:9002/sse#frag' || es.withCredentials !== true || es.readyState !== 0) return false;
        window.__es = es;
        const esClosed = new EventSource('http://127.0.0.1:9002/cancelled');
        esClosed.close();
        if (esClosed.readyState !== 2) return false;
        if (errName(() => new Worker('http://other.invalid:9003/m.js', { type: 'module' })) !== 'SecurityError') return false;
        if (errName(() => new Worker('http://other.invalid:9003/c.js')) !== 'SecurityError') return false;
        return true;
      })())JS");
      struct CmdInfo {
        std::uint32_t kind = 0;
        std::uint32_t flags = 0;
        std::string url;
        std::string credentials;
      };
      std::vector<CmdInfo> cmds;
      bindings_resources(
          bindings.session(), a.id(),
          [](void* data, const EngineResourceCommand* cmd) {
            if (!cmd) return;
            CmdInfo item;
            item.kind = cmd->kind;
            item.flags = cmd->flags;
            item.url.assign(reinterpret_cast<const char*>(cmd->url.data), cmd->url.len);
            item.credentials.assign(reinterpret_cast<const char*>(cmd->credentials.data),
                                    cmd->credentials.len);
            static_cast<std::vector<CmdInfo>*>(data)->push_back(std::move(item));
          },
          &cmds);
      bool saw_sse = false;
      for (const auto& c : cmds) {
        if (c.kind == 12 && c.url == "http://127.0.0.1:9002/sse#frag" && c.flags == 1) saw_sse = true;
        if (c.kind == 12 && c.url == "http://127.0.0.1:9002/cancelled")
          throw std::runtime_error("closed EventSource should not emit SSE_CONNECT");
      }
      if (!saw_sse) throw std::runtime_error("missing expected SSE_CONNECT command");
      Check(a, "window.__es.close(), window.__es.readyState === 2");
      Check(a, R"JS((() => {
        window.__mw = new Worker('data:text/javascript,1', { type: 'module', credentials: 'omit', name: 'mw' });
        return true;
      })())JS");
      cmds.clear();
      bindings_resources(
          bindings.session(), a.id(),
          [](void* data, const EngineResourceCommand* cmd) {
            if (!cmd) return;
            CmdInfo item;
            item.kind = cmd->kind;
            item.flags = cmd->flags;
            item.url.assign(reinterpret_cast<const char*>(cmd->url.data), cmd->url.len);
            item.credentials.assign(reinterpret_cast<const char*>(cmd->credentials.data),
                                    cmd->credentials.len);
            static_cast<std::vector<CmdInfo>*>(data)->push_back(std::move(item));
          },
          &cmds);
      bool saw_mw = false;
      for (const auto& c : cmds) {
        if (c.kind == 6 && (c.flags & 2) != 0 && (c.flags & 1) == 0 && c.credentials == "omit" &&
            c.url == "data:text/javascript,1") {
          saw_mw = true;
        }
      }
      if (!saw_mw) throw std::runtime_error("missing expected WORKER_MODULE command");
      Check(a, "window.__mw.terminate(), delete window.__mw, delete window.__es, true");
      bindings_resources(
          bindings.session(), a.id(),
          [](void*, const EngineResourceCommand*) {}, nullptr);
    }
    // SubtleCrypto / CryptoKey: Record fields (Uint8Array publicExponent), structuredClone, roundtrips.
    {
      Check(a, R"JS((() => {
        window.__cryptoOk = 'pending';
        (async () => {
          const s = crypto.subtle;
          const enc = new TextEncoder();
          const gcm = await s.generateKey({ name: 'AES-GCM', length: 256 }, false, ['decrypt', 'encrypt']);
          if (gcm.usages.join(',') !== 'encrypt,decrypt') throw new Error('usages');
          if (gcm.algorithm === gcm.algorithm || Object.isFrozen(gcm.algorithm)) throw new Error('alg identity');
          const cloned = structuredClone(gcm);
          if (cloned.extractable !== false) throw new Error('clone ext');
          const iv = new Uint8Array(12);
          const ct = await s.encrypt({ name: 'AES-GCM', iv }, cloned, enc.encode('hi'));
          const pt = await s.decrypt({ name: 'AES-GCM', iv }, gcm, ct);
          if (new TextDecoder().decode(pt) !== 'hi') throw new Error('gcm rt');
          const hmac = await s.generateKey({ name: 'HMAC', hash: 'SHA-256' }, true, ['sign', 'verify']);
          const hsig = await s.sign('HMAC', hmac, enc.encode('m'));
          if (!(await s.verify('HMAC', hmac, hsig, enc.encode('m')))) throw new Error('hmac');
          const ec = await s.generateKey({ name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify']);
          const esig = await s.sign({ name: 'ECDSA', hash: 'SHA-256' }, ec.privateKey, enc.encode('e'));
          if (!(await s.verify({ name: 'ECDSA', hash: 'SHA-256' }, ec.publicKey, esig, enc.encode('e')))) throw new Error('ecdsa');
          const rsa = await s.generateKey({ name: 'RSA-OAEP', modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: 'SHA-256' }, true, ['encrypt', 'decrypt']);
          if (!(rsa.publicKey.algorithm.publicExponent instanceof Uint8Array)) throw new Error('rsa exp');
          const rct = await s.encrypt({ name: 'RSA-OAEP', label: new Uint8Array([0xff, 0]) }, rsa.publicKey, enc.encode('r'));
          const rpt = await s.decrypt({ name: 'RSA-OAEP', label: new Uint8Array([0xff, 0]) }, rsa.privateKey, rct);
          if (new TextDecoder().decode(rpt) !== 'r') throw new Error('rsa rt');
          window.__cryptoOk = 'ok';
        })().catch(e => { window.__cryptoOk = String(e); });
        return true;
      })())JS");
      {
        v8::Isolate::Scope entered(engine.isolate());
        v8::HandleScope handles(engine.isolate());
        v8::Context::Scope ctx(a.context());
        engine.isolate()->PerformMicrotaskCheckpoint();
      }
      Check(a, "window.__cryptoOk", "ok");
      Check(a, "delete window.__cryptoOk");
    }
    // Web Streams: Readable/Writable/Transform/QueuingStrategy/Text+Compression/Blob/Response.
    {
      Check(a, R"JS((() => {
        window.__streamsOk = 'pending';
        (async () => {
          const rs = new ReadableStream({
            start(c) { c.enqueue('a'); c.enqueue('b'); c.close(); }
          });
          if (rs[Symbol.asyncIterator] !== rs.values) throw new Error('asyncIterator alias');
          const items = [];
          for await (const x of rs) items.push(x);
          if (items.join(',') !== 'a,b') throw new Error('for-await');
          const log = [];
          const ws = new WritableStream({ write(v) { log.push(v); } });
          const writer = ws.getWriter();
          await writer.write('x');
          await writer.close();
          if (log.join(',') !== 'x') throw new Error('writable');
          const ts = new TransformStream({ transform(c, ctrl) { ctrl.enqueue(c.toUpperCase()); } });
          const out = [];
          const r2 = new ReadableStream({ start(c) { c.enqueue('hi'); c.close(); } })
            .pipeThrough(ts);
          for await (const c of r2) out.push(c);
          if (out.join(',') !== 'HI') throw new Error('transform');
          const b1 = new ByteLengthQueuingStrategy({ highWaterMark: 16 });
          const b2 = new ByteLengthQueuingStrategy({ highWaterMark: 4 });
          if (b1.size !== b2.size || b1.size({ byteLength: 7 }) !== 7) throw new Error('blqs');
          const c1 = new CountQueuingStrategy({ highWaterMark: 2 });
          if (c1.size('anything') !== 1) throw new Error('cqs');
          const encOut = await new Response(
            new ReadableStream({ start(c) { c.enqueue('\uD83D'); c.enqueue('\uDE00'); c.close(); } })
              .pipeThrough(new TextEncoderStream())
              .pipeThrough(new CompressionStream('gzip'))
              .pipeThrough(new DecompressionStream('gzip'))
          ).text();
          if (encOut !== '\u{1F600}') throw new Error('codec pipe');
          const blobBytes = await new Response(new Blob(['hello']).stream()).text();
          if (blobBytes !== 'hello') throw new Error('blob.stream');
          const resp = new Response('{"ok":true}');
          if (!(resp.body instanceof ReadableStream) || resp.body !== resp.body) throw new Error('resp.body');
          const parsed = await resp.json();
          if (parsed.ok !== true || !resp.bodyUsed) throw new Error('resp.json');
          window.__streamsOk = 'ok';
        })().catch(e => { window.__streamsOk = String(e && e.stack ? e.stack : e); });
        return true;
      })())JS");
      {
        v8::Isolate::Scope entered(engine.isolate());
        v8::HandleScope handles(engine.isolate());
        v8::Context::Scope ctx(a.context());
        engine.isolate()->PerformMicrotaskCheckpoint();
      }
      Check(a, "window.__streamsOk", "ok");
      Check(a, "delete window.__streamsOk");
    }
    TestGc(a,bindings,engine.isolate());
    TestProbes(engine, agent, bytes);
    return 0;
  } catch(const std::exception& error) {
    std::cerr << error.what() << '\n'; return 1;
  }
}
