use crate::api::dom::Invocation;
impl crate::runtime::session::Session {
    pub(crate) fn construct_node(
        &mut self,
        call: Invocation<'_>,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::*;
        let Invocation {
            interface,
            receiver,
            args,
            ..
        } = call;
        let interface = self.plan.name(interface);
        let doc = *self.dom.graph.nodes.get(&receiver)?;
        let create = match interface {
            "Text" => "createTextNode",
            "Comment" => "createComment",
            "DocumentFragment" => "createDocumentFragment",
            _ => return None,
        };
        let value = self.dom.tree.invoke(doc, create, false, args)?;
        let mut reply = self.output(value)?;
        reply.kind = Kind::Bind;
        Some(reply)
    }
}

impl crate::runtime::session::Session {
    pub(crate) fn node_value(
        &mut self,
        call: Invocation<'_>,
    ) -> Option<crate::bridge::service::Output> {
        use crate::bridge::service::*;
        let Invocation {
            receiver,
            key,
            action,
            args,
            ..
        } = call;
        let key = self.plan.name(key);
        let service = &mut self.dom;
        let value = if let Some(collection) = service.graph.collections.get_mut(&receiver) {
            collection.invoke(&mut service.tree, key, action == Action::Set, args)?
        } else if let Some(&creator_doc) = service.graph.implementations.get(&receiver)
            && key == "createHTMLDocument"
        {
            let domain = service.loading.document_domain(&service.tree, creator_doc);
            let new_doc = service.tree.create_html_document(args.first()?.text());
            service.tree.set_document_inherited_domain(new_doc, domain);
            Value::Node(new_doc)
        } else {
            let id = *service.graph.nodes.get(&receiver)?;
            service.tree.invoke(id, key, action == Action::Set, args)?
        };
        self.output(value)
    }
}
