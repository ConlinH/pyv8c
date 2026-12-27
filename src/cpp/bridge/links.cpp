#include "bridge/state.h"
#include "bridge/observers.h"
#include <stdexcept>

namespace pyv8c::bridge {
using namespace v8;
namespace {
Local<Set> References(Local<Object> holder) {
  auto field = holder->GetInternalField(1);
  if (!field->IsValue() || !field.As<Value>()->IsSet()) return {};
  return field.As<Value>().As<Set>();
}
}  // namespace

// Links are private heap edges, not persistent handles. V8 can reclaim a cycle
// containing expandos, listeners and entire disconnected subtrees together.
bool State::LinkObjects(Local<Context> ctx, Local<Object> receiver, const ServiceReply& reply) {
  if (!reply.link_count) return true;
  Local<Context> realm;
  if (!receiver->GetCreationContext().ToLocal(&realm)) return false;
  const std::span links(reply.links, reply.link_count);
  // Keep roots alive while a batch splits or joins components. Installing a
  // new wrapper or growing a Set can invoke weak callbacks between two edges.
  LocalVector<Object> keep(vm);
  if (links.size() > 1) {
    keep.reserve(links.size());
    for (const auto& link : links) {
      if (auto obj = Lookup(link.handle); !obj.IsEmpty()) keep.push_back(obj);
    }
  }
  for (size_t i = 0; i < links.size(); ++i) {
    const auto& link = links[i];
    Local<Object> object = Lookup(link.handle);
    if (link.kind == ObjectLink::Create) {
      // Records and static lists use the observing Realm even when their
      // target has since moved to a different document.
      auto owner = Lookup(link.anchor);
      Local<Context> creation;
      if (owner.IsEmpty() || !owner->GetCreationContext().ToLocal(&creation)) return false;
      object = Wrap(creation, link.brand, link.handle);
      if (object.IsEmpty()) return false;
      keep.push_back(object);
      continue;
    }
    if (link.kind == ObjectLink::Notify || link.kind == ObjectLink::Enqueue) {
      if (link.handle != 0 && object.IsEmpty()) return false;
      if (!QueueObservation(*this, object, link)) return false;
      continue;
    }
    if (link.kind == ObjectLink::Member) {
      if (object.IsEmpty()) {
        auto creation = realm;
        if (auto doc = Lookup(link.document); !doc.IsEmpty() && !doc->GetCreationContext().ToLocal(&creation))
          return false;
        object = Wrap(creation, link.brand, link.handle);
        if (object.IsEmpty()) return false;
        if (links.size() > 1) keep.push_back(object);
      }
      auto& entry = *wrappers.at(link.handle);
      Local<Set> group = References(object);
      if (entry.anchor != link.anchor) {
        if (!group.IsEmpty() && group->Delete(ctx, object).IsNothing()) return false;
        if (link.anchor == link.handle) {
          group = Set::New(vm);
        } else {
          auto root = Lookup(link.anchor);
          if (root.IsEmpty()) return false;
          group = References(root);
        }
        if (group.IsEmpty() || group->Add(ctx, object).IsEmpty()) return false;
        object->SetInternalField(1, group);
        entry.anchor = link.anchor;
      }
      if (link.handle == link.anchor && link.handle != link.document) {
        auto doc = Lookup(link.document);
        auto key = Private::ForApi(vm, String::NewFromUtf8Literal(vm, "pyv8c.owner"));
        if (doc.IsEmpty() || !group->SetPrivate(ctx, key, doc).FromMaybe(false)) return false;
      }
      continue;
    }
    if (object.IsEmpty()) continue;
    auto target = Lookup(link.anchor);
    if (target.IsEmpty()) return false;
    auto refs = References(object);
    if (link.kind == ObjectLink::Release) {
      if (refs.IsEmpty() || !refs->Delete(ctx, target).FromMaybe(false)) return false;
      continue;
    }
    if (refs.IsEmpty()) {
      refs = Set::New(vm);
      object->SetInternalField(1, refs);
    }
    if (refs->Add(ctx, target).IsEmpty()) return false;
    if (link.kind == ObjectLink::SameObject) {
      auto key = Private::ForApi(vm, String::NewFromUtf8Literal(vm, "pyv8c.sameObject"));
      Local<Value> value;
      if (!target->GetPrivate(ctx, key).ToLocal(&value)) return false;
      auto retained = value->IsSet() ? value.As<Set>() : Set::New(vm);
      if (retained->Add(ctx, object).IsEmpty() ||
          (!value->IsSet() && !target->SetPrivate(ctx, key, retained).FromMaybe(false))) return false;
    }
  }
  return true;
}

Local<Object> State::WrapService(Local<Context> ctx, Local<Object> receiver, const ServiceReply& reply) {
  Local<Context> realm;
  if (!receiver->GetCreationContext().ToLocal(&realm)) return {};
  // A child Context can be the first to expose a node of its parent.
  // Use the owning document from the same graph as the GC links below.
  for (const auto& link : std::span(reply.links, reply.link_count)) {
    if (link.kind != ObjectLink::Member || link.handle != reply.handle) continue;
    if (auto doc = Lookup(link.document); !doc.IsEmpty() && !doc->GetCreationContext().ToLocal(&realm))
      return {};
    break;
  }
  auto object = Wrap(realm, reply.brand, reply.handle);
  if (object.IsEmpty() || !LinkObjects(ctx, receiver, reply)) return {};
  return object;
}
}  // namespace pyv8c::bridge
