use pyo3::{
    exceptions::{PyAttributeError, PyUnicodeEncodeError, PyValueError},
    prelude::*,
    pybacked::PyBackedStr,
    types::{PyDict, PyList, PyString, PyTuple, PyType},
};
use std::sync::RwLock;

type Cell = Option<PyBackedStr>;
enum Op {
    Present,
    Equal,
    Prefix,
    Suffix,
    Contains,
    Dash,
}
struct Rule {
    col: usize,
    op: Op,
    wanted: PyBackedStr,
}
struct Query<'py> {
    keys: Vec<(Bound<'py, PyAny>, bool)>,
    rules: Vec<Rule>,
}
fn text(obj: &Bound<'_, PyAny>) -> PyResult<Cell> {
    match obj.extract::<PyBackedStr>() {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.is_instance_of::<PyUnicodeEncodeError>(obj.py()) => Ok(None),
        Err(e) => Err(e),
    }
}
fn compile<'py>(obj: &Bound<'py, PyAny>) -> PyResult<Option<Query<'py>>> {
    let Ok(items) = obj.cast_exact::<PyTuple>() else {
        return Ok(None);
    };
    if !(1..=16).contains(&items.len()) {
        return Ok(None);
    }
    let mut q = Query {
        keys: vec![],
        rules: vec![],
    };
    for item in items.iter() {
        let Ok(t) = item.cast_exact::<PyTuple>() else {
            return Ok(None);
        };
        if t.len() != 3 {
            return Ok(None);
        }
        let (key, op, value) = (t.get_item(0)?, t.get_item(1)?, t.get_item(2)?);
        if !key.is_exact_instance_of::<PyString>() || !value.is_exact_instance_of::<PyString>() {
            return Ok(None);
        }
        let op = if op.is_none() {
            Op::Present
        } else {
            if !op.is_instance_of::<PyString>() {
                return Ok(None);
            }
            match text(&op)?.as_deref() {
                Some("=") => Op::Equal,
                Some("^=") => Op::Prefix,
                Some("$=") => Op::Suffix,
                Some("*=") => Op::Contains,
                Some("|=") => Op::Dash,
                _ => return Ok(None),
            }
        };
        let Some(wanted) = text(&value)? else {
            return Ok(None);
        };
        let mut col = 0;
        while col < q.keys.len() && !key.eq(&q.keys[col].0)? {
            col += 1;
        }
        if col == q.keys.len() {
            q.keys.push((key, false));
        }
        q.keys[col].1 |= !matches!(op, Op::Present);
        q.rules.push(Rule { col, op, wanted });
    }
    Ok(Some(q))
}
fn scan(cells: &[Cell], cols: usize, rules: &[Rule]) -> Vec<usize> {
    cells
        .chunks_exact(cols)
        .enumerate()
        .filter_map(|(i, row)| {
            rules
                .iter()
                .all(|r| {
                    let Some(v) = row[r.col].as_deref() else {
                        return false;
                    };
                    let w: &str = &r.wanted;
                    match r.op {
                        Op::Present => true,
                        Op::Equal => v == w,
                        Op::Prefix => !w.is_empty() && v.starts_with(w),
                        Op::Suffix => !w.is_empty() && v.ends_with(w),
                        Op::Contains => !w.is_empty() && v.contains(w),
                        Op::Dash => v == w || v.strip_prefix(w).is_some_and(|s| s.starts_with('-')),
                    }
                })
                .then_some(i)
        })
        .collect()
}

#[pyclass(frozen, module = "pyv8c._native.dom")]
struct AttributeProjection {
    rows: usize,
    cols: usize,
    cells: RwLock<Vec<Cell>>,
}
fn load_row(values: &Bound<'_, PyAny>, cols: usize, out: &mut Vec<Cell>) -> PyResult<bool> {
    let Ok(row) = values.cast_exact::<PyTuple>() else {
        return Ok(false);
    };
    if row.len() != cols {
        return Ok(false);
    }
    for v in row.iter() {
        out.push(if v.is_none() {
            None
        } else {
            if !v.is_exact_instance_of::<PyString>() {
                return Ok(false);
            }
            let Some(s) = text(&v)? else { return Ok(false) };
            Some(s)
        });
    }
    Ok(true)
}
#[pyfunction]
fn create_attribute_projection(
    values: &Bound<'_, PyAny>,
    columns: isize,
) -> PyResult<Option<AttributeProjection>> {
    let Ok(rows) = values.cast_exact::<PyTuple>() else {
        return Ok(None);
    };
    if !(1..=16).contains(&columns) || rows.len() > 16384 {
        return Ok(None);
    }
    let cols = columns as usize;
    let mut cells = Vec::with_capacity(rows.len() * cols);
    for row in rows.iter() {
        if !load_row(&row, cols, &mut cells)? {
            return Ok(None);
        }
    }
    Ok(Some(AttributeProjection {
        rows: rows.len(),
        cols,
        cells: RwLock::new(cells),
    }))
}
fn projection<'a>(obj: &'a Bound<'_, PyAny>) -> PyResult<&'a AttributeProjection> {
    obj.cast::<AttributeProjection>()
        .map(|p| p.get())
        .map_err(|_| PyValueError::new_err("invalid attribute projection"))
}
#[pyfunction]
fn update_attribute_projection(
    obj: &Bound<'_, PyAny>,
    row: isize,
    values: &Bound<'_, PyAny>,
) -> PyResult<bool> {
    let p = projection(obj)?;
    if row < 0 || row as usize >= p.rows {
        return Ok(false);
    }
    let mut replacement = Vec::with_capacity(p.cols);
    if !load_row(values, p.cols, &mut replacement)? {
        return Ok(false);
    }
    let Ok(mut cells) = p.cells.try_write() else {
        return Ok(false);
    };
    let start = row as usize * p.cols;
    cells[start..start + p.cols].swap_with_slice(&mut replacement);
    Ok(true)
}
#[pyfunction]
fn match_attribute_projection<'py>(
    py: Python<'py>,
    obj: &Bound<'py, PyAny>,
    nodes: &Bound<'py, PyAny>,
    predicates: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let p = projection(obj)?;
    let Ok(nodes) = nodes.cast_exact::<PyTuple>() else {
        return Ok(None);
    };
    let Some(q) = compile(predicates)? else {
        return Ok(None);
    };
    if nodes.len() != p.rows || q.keys.len() != p.cols {
        return Ok(None);
    }
    let ids = py.detach(|| scan(&p.cells.read().unwrap(), p.cols, &q.rules));
    py.check_signals()?;
    let out = PyList::empty(py);
    for id in ids {
        out.append(nodes.get_item(id)?)?;
    }
    Ok(Some(out))
}
#[pyfunction]
fn match_attribute_batch<'py>(
    py: Python<'py>,
    nodes: &Bound<'py, PyAny>,
    tag: &Bound<'py, PyAny>,
    predicates: &Bound<'py, PyAny>,
    element_type: &Bound<'py, PyAny>,
    attribute_type: &Bound<'py, PyAny>,
    default_access: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let (Ok(nodes), Ok(defaults), Ok(el), Ok(at)) = (
        nodes.cast_exact::<PyTuple>(),
        default_access.cast_exact::<PyTuple>(),
        element_type.cast::<PyType>(),
        attribute_type.cast::<PyType>(),
    ) else {
        return Ok(None);
    };
    if defaults.len() != 3 || !tag.is_exact_instance_of::<PyString>() {
        return Ok(None);
    }
    let Some(q) = compile(predicates)? else {
        return Ok(None);
    };
    let cols = q.keys.len();
    let out = PyList::empty(py);
    let present = PyString::new(py, "").extract::<PyBackedStr>()?;
    for start in (0..nodes.len()).step_by(4096) {
        let end = nodes.len().min(start + 4096);
        let ty = nodes.get_item(start)?.get_type();
        let mut fast = ty.is_exact_instance_of::<PyType>() && ty.is_subclass(el)?;
        if fast {
            for (i, name) in ["attributes", "__getattribute__", "__getattr__"]
                .iter()
                .enumerate()
            {
                match ty.getattr(*name) {
                    Ok(v) => fast = v.is(&defaults.get_item(i)?),
                    Err(e) if e.is_instance_of::<PyAttributeError>(py) => fast = false,
                    Err(e) => return Err(e),
                }
                if !fast {
                    break;
                }
            }
        }
        let mut cells = Vec::new();
        cells.resize_with((end - start) * cols, || None);
        for index in start..end {
            let node = nodes.get_item(index)?;
            fast &= node.get_type().is(&ty);
            if !fast && !node.is_instance(el)? {
                return Ok(None);
            }
            let name = node.getattr("localName")?;
            if !name.is_exact_instance_of::<PyString>() || !name.eq(tag)? {
                return Ok(None);
            }
            let attrs = if fast {
                match node.getattr("_attribute_map") {
                    Ok(v) => v,
                    Err(e) if e.is_instance_of::<PyAttributeError>(py) => {
                        fast = false;
                        node.getattr("attributes")?
                    }
                    Err(e) => return Err(e),
                }
            } else {
                node.getattr("attributes")?
            };
            let Ok(map) = attrs.cast::<PyDict>() else {
                return Ok(None);
            };
            if !attrs.get_type().is(at) {
                return Ok(None);
            }
            for (col, (key, needs_text)) in q.keys.iter().enumerate() {
                let Some(v) = map.get_item(key)? else { break };
                if v.is_none() {
                    break;
                }
                cells[(index - start) * cols + col] = Some(if *needs_text {
                    if !v.is_exact_instance_of::<PyString>() {
                        return Ok(None);
                    }
                    let Some(s) = text(&v)? else { return Ok(None) };
                    s
                } else {
                    present.clone_ref(py)
                });
            }
        }
        let ids = py.detach(|| scan(&cells, cols, &q.rules));
        py.check_signals()?;
        for id in ids {
            out.append(nodes.get_item(start + id)?)?;
        }
    }
    Ok(Some(out))
}
pub fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_function(wrap_pyfunction!(match_attribute_batch, module)?)?;
    module.add_function(wrap_pyfunction!(create_attribute_projection, module)?)?;
    module.add_function(wrap_pyfunction!(update_attribute_projection, module)?)?;
    module.add_function(wrap_pyfunction!(match_attribute_projection, module)?)?;
    Ok(())
}
