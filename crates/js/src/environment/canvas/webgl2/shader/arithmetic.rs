//! Matrices stay column-major until multiplication or indexing produces
//! individual scalar expressions. Only those scalars reach the rasterizer.
use super::*;

pub(super) fn matrix(
    cols: usize,
    rows: usize,
    element: impl Fn(usize, usize) -> Input,
) -> Vec<Input> {
    let entries = (0..cols * rows)
        .map(|i| element(i / rows, i % rows))
        .collect();
    vec![Input::Matrix(cols, entries)]
}

pub(super) fn shape(value: &[Input]) -> (usize, usize) {
    match value {
        [Input::Matrix(cols, entries)] => (*cols, entries.len() / cols),
        _ => (1, value.len()),
    }
}

pub(super) fn column(value: &[Input], index: usize) -> Result<Vec<Input>> {
    if let [Input::Matrix(cols, entries)] = value {
        if index >= *cols {
            return Err("Column out of range");
        }
        let rows = entries.len() / cols;
        Ok(entries[index * rows..(index + 1) * rows].to_vec())
    } else {
        Ok(vec![value
            .get(index)
            .ok_or("Component index out of range")?
            .clone()])
    }
}

pub(super) fn cost(value: &[Input]) -> usize {
    match value {
        [Input::Matrix(_, entries)] => entries.iter().map(Input::cost).sum(),
        _ => value.iter().map(Input::cost).sum(),
    }
}

pub(super) fn binary(op: u8, mut lhs: Vec<Input>, mut rhs: Vec<Input>) -> Result<Vec<Input>> {
    let (lc, lr) = shape(&lhs);
    let (rc, rr) = shape(&rhs);
    if lr > 4 || rr > 4 {
        return Err("Arithmetic on arrays is not allowed");
    }
    let scalar = (1, 1);
    let left = (lc, lr);
    let right = (rc, rr);
    let combine = |a, b| Input::Binary(op, Box::new((a, b)));
    if lc == 1 && rc == 1 {
        if lr == 1 {
            lhs.resize(rr, lhs[0].clone())
        }
        if rr == 1 {
            rhs.resize(lr, rhs[0].clone())
        }
        if lhs.len() != rhs.len() {
            return Err("Operands have incompatible sizes");
        }
        return Ok(lhs
            .into_iter()
            .zip(rhs)
            .map(|(a, b)| combine(a, b))
            .collect());
    }
    let entries = |mut v: Vec<Input>| {
        if matches!(v.as_slice(), [Input::Matrix(..)]) {
            let Input::Matrix(_, items) = v.remove(0) else {
                unreachable!()
            };
            items
        } else {
            v
        }
    };
    let a = entries(lhs);
    let b = entries(rhs);
    if op == b'*' && left != scalar && right != scalar {
        // The left vector of v*M is a row, the right vector of M*v a column.
        let inner = if lc == 1 { lr } else { lc };
        if inner != rr {
            return Err("Invalid matrix product");
        }
        let rows = if lc == 1 { 1 } else { lr };
        let dot = |c: usize, r: usize| {
            (0..inner)
                .map(|k| combine(a[k * rows + r].clone(), b[c * rr + k].clone()))
                .reduce(|x, y| Input::Binary(b'+', Box::new((x, y))))
                .unwrap()
        };
        return Ok(if rows == 1 {
            (0..rc).map(|c| dot(c, 0)).collect()
        } else if rc == 1 {
            (0..rows).map(|r| dot(0, r)).collect()
        } else {
            matrix(rc, rows, dot)
        });
    }
    if left != right && left != scalar && right != scalar {
        return Err("Invalid matrix dimensions");
    }
    let (cols, rows) = if lc > 1 { left } else { right };
    Ok(matrix(cols, rows, |c, r| {
        let i = c * rows + r;
        combine(a[i % a.len()].clone(), b[i % b.len()].clone())
    }))
}

// Dynamic indices are evaluated against the pre-assignment expressions.
// A read outside the vector yields zero, a write leaves it unchanged.
pub(super) fn indexed(value: &[Input], index: &Input) -> Result<Vec<Input>> {
    let (cols, rows) = shape(value);
    let n = if cols > 1 { cols } else { rows };
    if !(2..=4).contains(&n) {
        return Err("Expected matrix or vector");
    }
    if let Some(i) = index.constant() {
        if i < 0. || i.fract() != 0. {
            return Err("Invalid component index");
        }
        return column(value, i as usize);
    }
    let width = if cols > 1 { rows } else { 1 };
    if cost(value) + n * width * (index.cost() + 4) > 4096 {
        return Err("Index expression too large");
    }
    let mut result = vec![Input::Number(0.); width];
    for i in 0..n {
        for (dest, src) in result.iter_mut().zip(column(value, i)?) {
            *dest = choose(index, i, src, std::mem::replace(dest, Input::Number(0.)));
        }
    }
    Ok(result)
}

pub(super) fn choose(index: &Input, i: usize, yes: Input, no: Input) -> Input {
    let test = Input::Binary(b'=', Box::new((index.clone(), Input::Number(i as f64))));
    Input::Select(Box::new((test, yes, no)))
}

// Balance the reduction so large arrays never produce a linear call stack.
pub(super) fn equal(a: &[Input], b: &[Input]) -> Input {
    if a.len() == 1 {
        return Input::Binary(b'=', Box::new((a[0].clone(), b[0].clone())));
    }
    let mid = a.len() / 2;
    Input::Binary(
        b'*',
        Box::new((equal(&a[..mid], &b[..mid]), equal(&a[mid..], &b[mid..]))),
    )
}

// Rebuild the enclosing vector or matrix after assigning one element.
// Nested subscripts are written back from the innermost index outwards.
pub(super) fn write_index(old: &[Input], index: &Input, value: &[Input]) -> Result<Vec<Input>> {
    let (cols, rows) = shape(old);
    let width = if cols > 1 { rows } else { 1 };
    let count = if cols > 1 { cols } else { rows };
    if shape(value) != (1, width)
        || cost(old) + count * (cost(value) + width * (index.cost() + 4)) > 8192
    {
        return Err("Invalid or oversized indexed assignment");
    }
    let mut result = Vec::with_capacity(count * width);
    for i in 0..count {
        for (previous, new) in column(old, i)?.into_iter().zip(value) {
            result.push(match index.constant() {
                Some(c) if c == i as f64 => new.clone(),
                Some(_) => previous,
                None => choose(index, i, new.clone(), previous),
            })
        }
    }
    Ok(if cols > 1 {
        vec![Input::Matrix(cols, result)]
    } else {
        result
    })
}
