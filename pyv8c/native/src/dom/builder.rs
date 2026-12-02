use super::fragment::{self, LIMIT};
use pyo3::{
    exceptions::{PyTypeError, PyUnicodeEncodeError, PyValueError},
    prelude::*,
    types::{PyDict, PyList, PyString, PyTuple},
};
type Obj<'p> = Bound<'p, PyAny>;
fn tuple<'a, 'p>(o: &'a Obj<'p>, n: usize) -> PyResult<&'a Bound<'p, PyTuple>> {
    o.cast::<PyTuple>()
        .ok()
        .filter(|t| t.len() == n)
        .ok_or_else(|| PyTypeError::new_err("invalid DOM construction token"))
}
struct Tree<'a, 'p> {
    stack: &'a Bound<'p, PyList>,
    services: &'a Obj<'p>,
    classes: &'a Bound<'p, PyDict>,
    voids: &'a Obj<'p>,
    closers: &'a Bound<'p, PyDict>,
    text_type: &'a Obj<'p>,
    init: &'a Obj<'p>,
    methods: &'a Bound<'p, PyTuple>,
    fragment: bool,
}
impl<'a, 'p> Tree<'a, 'p> {
    fn parent(&self) -> PyResult<Obj<'p>> {
        self.stack.get_item(self.stack.len().saturating_sub(1))
    }
    fn ordinary(&self) -> PyResult<bool> {
        if self.fragment && self.stack.len() == 1 {
            return Ok(true);
        }
        let tag = self
            .parent()?
            .getattr(pyo3::intern!(self.stack.py(), "localName"))?;
        Ok(self.classes.contains(&tag)? || tag.eq("body")?)
    }
    fn class(&self, tag: &Obj<'p>) -> PyResult<Option<Obj<'p>>> {
        let Some(c) = self.classes.get_item(tag)? else {
            return Ok(None);
        };
        let init = c.getattr(pyo3::intern!(self.stack.py(), "__init__"))?;
        let hook = c.getattr(pyo3::intern!(self.stack.py(), "_on_tree_inserted"))?;
        Ok((init.is(self.init) && hook.is_none()).then_some(c))
    }
    fn ordinary_method(&self, m: &Obj<'p>, parent: &Obj<'p>, i: usize) -> PyResult<bool> {
        Ok(m.get_type().is(&self.methods.get_item(2)?)
            && m.getattr(pyo3::intern!(self.stack.py(), "__func__"))?
                .is(&self.methods.get_item(i)?)
            && m.getattr(pyo3::intern!(self.stack.py(), "__self__"))?
                .is(parent))
    }
    fn append(&self, n: &Obj<'p>) -> PyResult<()> {
        let p = self.parent()?;
        let insert = p.getattr(pyo3::intern!(self.stack.py(), "append_child"))?;
        if self.ordinary_method(&insert, &p, 0)?
            && self.ordinary_method(
                &p.getattr(pyo3::intern!(self.stack.py(), "_adopt_child"))?,
                &p,
                1,
            )?
        {
            let old = n.getattr(pyo3::intern!(self.stack.py(), "parentNode"))?;
            let children = n.getattr(pyo3::intern!(self.stack.py(), "_children"))?;
            let hook = n.getattr(pyo3::intern!(self.stack.py(), "_on_tree_inserted"))?;
            let shadow = n.getattr(pyo3::intern!(self.stack.py(), "_shadow_root"))?;
            let ns = n.getattr(pyo3::intern!(self.stack.py(), "_services"))?;
            let ps = p.getattr(pyo3::intern!(self.stack.py(), "_services"))?;
            if old.is_none()
                && (children.cast::<PyList>().is_ok_and(|l| l.is_empty())
                    || children.cast_exact::<PyTuple>().is_ok_and(|t| t.is_empty()))
                && hook.is_none()
                && shadow.is_none()
                && ns.is(&ps)
            {
                p.call_method0(pyo3::intern!(self.stack.py(), "_invalidate_tree"))?;
                let children = p.getattr(pyo3::intern!(self.stack.py(), "_children"))?;
                let children = children
                    .cast::<PyList>()
                    .map_err(|_| PyTypeError::new_err("DOM children must be a list"))?;
                n.setattr("parentNode", &p)?;
                return children.append(n);
            }
        }
        insert.call1((n,))?;
        Ok(())
    }
    fn open(
        &self,
        c: Obj<'p>,
        tag: &Obj<'p>,
        attrs: &Bound<'p, PyDict>,
        closed: &Obj<'p>,
    ) -> PyResult<()> {
        if let Some(close) = self.closers.get_item(tag)? {
            while self.stack.len() > 1
                && close.contains(
                    self.parent()?
                        .getattr(pyo3::intern!(self.stack.py(), "localName"))?,
                )?
            {
                self.stack.del_item(self.stack.len() - 1)?;
            }
        }
        let kw = PyDict::new(tag.py());
        kw.set_item("services", self.services)?;
        kw.set_item("attributes", attrs)?;
        let n = c.call((tag,), Some(&kw))?;
        n.setattr("_raw_text", "")?;
        n.setattr("_parser_created", true)?;
        self.append(&n)?;
        let closed = closed.is_truthy()?;
        let void = self.voids.contains(tag)?;
        if !closed
            && !void
            && (self.fragment
                || !n
                    .getattr(pyo3::intern!(self.stack.py(), "parentNode"))?
                    .is_none())
        {
            self.stack.append(n)?;
        }
        Ok(())
    }
    fn close(&self, name: &Obj<'p>) -> PyResult<()> {
        for i in (1..self.stack.len()).rev() {
            if self.stack.get_item(i)?.getattr("localName")?.eq(name)? {
                self.stack.del_slice(i, self.stack.len())?;
                break;
            }
        }
        Ok(())
    }
    fn text(&self, v: &Obj<'p>) -> PyResult<()> {
        let kw = PyDict::new(v.py());
        kw.set_item("services", self.services)?;
        self.append(&self.text_type.call((v,), Some(&kw))?)
    }
}
#[pyfunction(signature=(tokens,index,stack,services,classes,voids,closers,text_type,decode,element_init,methods,parser,fragment=false,/))]
fn build_batch<'p>(
    py: Python<'p>,
    tokens: &Bound<'p, PyList>,
    index: isize,
    stack: &Bound<'p, PyList>,
    services: &Obj<'p>,
    classes: &Bound<'p, PyDict>,
    voids: &Obj<'p>,
    closers: &Bound<'p, PyDict>,
    text_type: &Obj<'p>,
    decode: &Obj<'p>,
    element_init: &Obj<'p>,
    methods: &Obj<'p>,
    parser: &Obj<'p>,
    fragment: bool,
) -> PyResult<usize> {
    let tree = Tree {
        stack,
        services,
        classes,
        voids,
        closers,
        text_type,
        init: element_init,
        methods: tuple(methods, 3)?,
        fragment,
    };
    if stack.is_empty() {
        return Err(PyTypeError::new_err("invalid DOM construction state"));
    }
    let mut i = usize::try_from(index)
        .ok()
        .filter(|i| *i <= tokens.len())
        .ok_or_else(|| PyValueError::new_err("DOM token index is out of range"))?;
    let limit = tokens.len().min(i + LIMIT);
    while i < limit && i < tokens.len() && tree.ordinary()? {
        let tok = tokens.get_item(i)?;
        let tok = tuple(&tok, 2)?;
        let k = tok.get_item(0)?;
        let v = tok.get_item(1)?;
        let consume = || -> PyResult<()> {
            tokens.set_item(i, py.None())?;
            parser.setattr("index", i + 1)
        };
        if !k.is_instance_of::<PyString>() {
            break;
        }
        if k.eq("start")? {
            let t = tuple(&v, 3)?;
            let tag = t.get_item(0)?;
            let attrs = t.get_item(1)?;
            let closed = t.get_item(2)?;
            let attrs = attrs
                .cast::<PyList>()
                .map_err(|_| PyTypeError::new_err("invalid DOM start token"))?;
            if !tag.is_instance_of::<PyString>() {
                return Err(PyTypeError::new_err("invalid DOM start token"));
            }
            let Some(c) = tree.class(&tag)? else { break };
            let dict = PyDict::new(py);
            let mut handler = false;
            for pair in attrs.iter() {
                let pair = tuple(&pair, 2)?;
                let key = pair.get_item(0)?;
                let val = pair.get_item(1)?;
                let key = key
                    .cast::<PyString>()
                    .map_err(|_| PyTypeError::new_err("invalid DOM attribute"))?;
                if !val.is_none() && !val.is_instance_of::<PyString>() {
                    return Err(PyTypeError::new_err("invalid DOM attribute"));
                }
                if key.to_string_lossy().starts_with("on") {
                    handler = true;
                    break;
                }
                if val.is_none() {
                    dict.set_item(key, "")?
                } else {
                    dict.set_item(key, val)?
                }
            }
            if handler {
                break;
            }
            consume()?;
            tree.open(c, &tag, &dict, &closed)?;
        } else if k.eq("end")? {
            if !v.is_instance_of::<PyString>() {
                return Err(PyTypeError::new_err("invalid DOM end token"));
            }
            if !classes.contains(&v)? {
                break;
            }
            consume()?;
            tree.close(&v)?;
        } else if k.eq("data")? {
            let s = v
                .cast::<PyString>()
                .map_err(|_| PyTypeError::new_err("invalid DOM text token"))?;
            consume()?;
            let text = if !fragment && s.to_string_lossy().contains('&') {
                decode.call1((&v,))?
            } else {
                v
            };
            tree.text(&text)?;
        } else {
            break;
        }
        i += 1;
    }
    py.check_signals()?;
    Ok(i)
}
#[pyfunction(signature=(html,offset,stack,services,classes,voids,closers,text_type,element_init,methods,/))]
fn build_fragment<'p>(
    py: Python<'p>,
    html: &'p Bound<'p, PyString>,
    offset: isize,
    stack: &Bound<'p, PyList>,
    services: &Obj<'p>,
    classes: &Bound<'p, PyDict>,
    voids: &Obj<'p>,
    closers: &Bound<'p, PyDict>,
    text_type: &Obj<'p>,
    element_init: &Obj<'p>,
    methods: &Obj<'p>,
) -> PyResult<Option<(isize, bool, bool)>> {
    let tree = Tree {
        stack,
        services,
        classes,
        voids,
        closers,
        text_type,
        init: element_init,
        methods: tuple(methods, 3)?,
        fragment: true,
    };
    if stack.is_empty() {
        return Err(PyTypeError::new_err("invalid DOM construction state"));
    }
    let s = match html.to_str() {
        Ok(s) => s,
        Err(e) if e.is_instance_of::<PyUnicodeEncodeError>(py) => return Ok(None),
        Err(e) => return Err(e),
    };
    let offset = offset as usize;
    if !s.is_char_boundary(offset) {
        return Err(PyValueError::new_err(
            "fragment byte offset is out of range",
        ));
    }
    let (tokens, attrs, end, fallback) = py.detach(|| fragment::scan(s.as_bytes(), offset));
    py.check_signals()?;
    let mut names = std::collections::HashMap::new();
    let mut name = |b: &'p [u8]| -> Bound<'p, PyString> {
        names
            .entry(b)
            .or_insert_with(|| {
                PyString::new(py, &std::str::from_utf8(b).unwrap().to_ascii_lowercase())
            })
            .clone()
    };
    for t in tokens {
        let stop = Some((t.offset as isize, true, true));
        if !tree.ordinary()? {
            return Ok(stop);
        }
        if t.kind == 2 {
            tree.text(&PyString::new(py, std::str::from_utf8(t.value).unwrap()))?;
            continue;
        }
        let tag = name(t.value);
        if t.kind == 1 {
            if !classes.contains(&tag)? {
                return Ok(stop);
            }
            tree.close(&tag)?
        } else {
            let Some(c) = tree.class(&tag)? else {
                return Ok(stop);
            };
            let dict = PyDict::new(py);
            for &(k, v) in &attrs[t.first..t.first + t.count] {
                if k.get(..2).is_some_and(|v| v.eq_ignore_ascii_case(b"on")) {
                    return Ok(stop);
                }
                dict.set_item(name(k), std::str::from_utf8(v).unwrap())?;
            }
            tree.open(c, &tag, &dict, t.closed.into_pyobject(py)?.as_any())?;
        }
    }
    py.check_signals()?;
    Ok(Some((
        if !fallback && end == s.len() {
            -1
        } else {
            end as isize
        },
        fallback,
        false,
    )))
}
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(build_batch, m)?)?;
    m.add_function(wrap_pyfunction!(build_fragment, m)?)?;
    Ok(())
}
