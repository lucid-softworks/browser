//! Cache only requested base-value wrappers. The list owns the cache,
//! and a truncated wrapper loses its back-reference before the slot is reused.
use super::*;

fn tokens(raw: &str) -> impl Iterator<Item = &str> {
    raw.split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|t| !t.is_empty())
}

pub(super) fn get(ctx: &mut Ctx, list: &Value, name: &str, values: &Values, i: usize) -> Js {
    let mut cache = ctx.member_get(list, "__items")?;
    if cache.as_obj().is_none() {
        cache = ctx.make_array(vec![]);
        wrappers::hidden(ctx, list, "__items", cache.clone())?;
    }
    let key = i.to_string();
    let held = ctx.member_get(&cache, &key)?;
    if held.as_obj().is_some() {
        return Ok(held);
    }
    let item = match name {
        "points" => geometry::make(ctx, "SVGPoint", &[0., 0.])?,
        "transform" | "gradientTransform" | "patternTransform" => {
            matrix::make(ctx, "matrix", &Matrix::IDENTITY.0)?
        }
        "rotate" => object(ctx, "SVGNumber")?,
        _ => object(ctx, "SVGLength")?,
    };
    wrappers::hidden(ctx, &item, "__list", list.clone())?;
    wrappers::hidden(ctx, &item, "__index", Num(i as f64))?;
    ctx.member_set(&cache, &key, item.clone())?;
    values.update(ctx, &item, i)?;
    Ok(item)
}
pub(super) enum Values<'a> {
    Functions(Vec<(String, Vec<f64>)>),
    Points(Vec<f64>),
    Numbers(Vec<&'a str>),
}
impl<'a> Values<'a> {
    pub(super) fn parse(name: &str, raw: &'a str) -> Self {
        match name {
            "transform" | "gradientTransform" | "patternTransform" => {
                Self::Functions(transforms(raw))
            }
            "points" => Self::Points(
                tokens(raw)
                    .map(number_token)
                    .collect::<Option<Vec<_>>>()
                    .unwrap_or_default(),
            ),
            _ => {
                let mut words: Vec<_> = tokens(raw).collect();
                let valid = words.iter().all(|word| {
                    if name == "rotate" {
                        return number_token(word).is_some();
                    }
                    let (_, _, unit, suffix) = geometry::length(word);
                    unit != 0 && number_token(&word[..word.len() - suffix.len()]).is_some()
                });
                if !valid {
                    words.clear();
                }
                Self::Numbers(words)
            }
        }
    }
    pub(super) fn len(&self) -> usize {
        match self {
            Self::Functions(v) => v.len(),
            Self::Points(v) => v.len() / 2,
            Self::Numbers(v) => v.len(),
        }
    }
    fn update(&self, ctx: &mut Ctx, item: &Value, i: usize) -> Js<()> {
        match self {
            Self::Functions(v) => {
                let (kind, args) = &v[i];
                let (m, ty, angle) = Matrix::transform(kind, args);
                matrix::update(ctx, item, m, ty, angle)?;
            }
            Self::Points(v) => {
                let d = ctx.member_get(item, "__d")?;
                ctx.member_set(&d, "0", Num(v[i * 2]))?;
                ctx.member_set(&d, "1", Num(v[i * 2 + 1]))?;
            }
            Self::Numbers(v) => {
                let (_, n, unit, _) = geometry::length(v[i]);
                wrappers::hidden(ctx, item, "__v", Num(n))?;
                wrappers::hidden(ctx, item, "__unit", Num(unit.max(1) as f64))?;
            }
        }
        Ok(())
    }
}
pub(crate) fn changed(ctx: &mut Ctx, el: &Value, name: &str) -> Js<()> {
    if !matches!(
        name,
        "rotate"
            | "x"
            | "y"
            | "dx"
            | "dy"
            | "points"
            | "transform"
            | "gradientTransform"
            | "patternTransform"
    ) {
        return Ok(());
    }
    let properties = ctx.member_get(el, "__svgCache")?;
    if properties.as_obj().is_none() {
        return Ok(());
    }
    let mut list = ctx.member_get(&properties, name)?;
    if list.as_obj().is_none() {
        return Ok(());
    }
    if name != "points" {
        list = ctx.member_get(&list, "__base")?;
    }
    if list.as_obj().is_none() {
        return Ok(());
    }
    let cache = ctx.member_get(&list, "__items")?;
    if cache.as_obj().is_none() {
        return Ok(());
    }
    let source = Source::read(ctx, &list)?;
    let values = Values::parse(name, &source.raw);
    let old_len = stored(ctx, &cache, "length", 0.)? as usize;
    for i in 0..old_len {
        let item = ctx.member_get(&cache, &i.to_string())?;
        if item.as_obj().is_none() {
            continue;
        }
        if i < values.len() {
            values.update(ctx, &item, i)?;
        } else {
            ctx.member_set(&item, "__list", Undefined)?;
        }
    }
    if old_len > values.len() {
        ctx.member_set(&cache, "length", Num(values.len() as f64))?;
    }
    Ok(())
}
pub(in crate::svg_interfaces::members) fn commit(
    ctx: &mut Ctx,
    item: &Value,
    transform: Option<String>,
) -> Js<()> {
    let list = ctx.member_get(item, "__list")?;
    if list.as_obj().is_none() {
        return Ok(());
    }
    let i = stored(ctx, item, "__index", 0.)? as usize;
    let source = Source::read(ctx, &list)?;
    let mut words: Vec<_> = if transform.is_some() {
        Vec::new()
    } else {
        tokens(&source.raw).map(str::to_owned).collect()
    };
    if let Some(function) = transform {
        words = source
            .raw
            .split_inclusive(')')
            .map(|s| {
                s.trim_start_matches(|c: char| c.is_whitespace() || c == ',')
                    .to_owned()
            })
            .collect();
        if let Some(slot) = words.get_mut(i) {
            *slot = function;
        }
    } else if source.name == "points" {
        let data = ctx.member_get(item, "__d")?;
        for j in 0..2 {
            if let Some(slot) = words.get_mut(i.saturating_mul(2).saturating_add(j)) {
                *slot = stored(ctx, &data, &j.to_string(), 0.)?.to_string();
            }
        }
    } else if let Some(slot) = words.get_mut(i) {
        let v = read(ctx, item, "valueAsString", false)?;
        *slot = ctx.coerce_string(&v)?.to_string();
    }
    write(ctx, &source.el, &source.name, Value::str(words.join(" ")))?;
    Ok(())
}
