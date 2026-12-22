//! Reads BlueByte's binary tree format (FileDB/BBDom V2 and V3).
use crate::rda::{Res, cut, u32_at};
use std::collections::HashMap;

/// A node has either children or data.
pub struct Node<'a> {
    pub name: &'a str,
    pub kids: Vec<Node<'a>>,
    pub data: Option<&'a [u8]>,
}

/// Signed integer, least significant byte first.
pub fn int(b: &[u8]) -> i64 {
    let b = &b[..b.len().min(8)];
    let fill = if b.last().is_some_and(|x| x & 0x80 != 0) { 0xFF } else { 0 };
    let mut out = [fill; 8];
    out[..b.len()].copy_from_slice(b);
    i64::from_le_bytes(out)
}

pub fn utf16(b: &[u8]) -> String {
    char::decode_utf16(b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]]))).map(|c| c.unwrap_or('\u{FFFD}')).collect()
}

impl<'a> Node<'a> {
    pub fn get(&self, name: &str) -> Option<&Node<'a>> {
        self.kids.iter().find(|c| c.name == name)
    }

    pub fn path(&self, names: &[&str]) -> Option<&Node<'a>> {
        names.iter().try_fold(self, |n, x| n.get(x))
    }

    /// Children below a path; empty if it does not exist.
    pub fn list(&self, names: &[&str]) -> &[Node<'a>] {
        self.path(names).map_or(&[], |n| &n.kids)
    }

    /// Keys and values alternate in lists.
    pub fn pairs(&self) -> impl Iterator<Item = (&Node<'a>, &Node<'a>)> {
        self.kids.chunks_exact(2).map(|c| (&c[0], &c[1]))
    }

    /// The node and everything below it, in file order.
    pub fn walk(&self) -> impl Iterator<Item = &Node<'a>> {
        let mut stack = vec![self];
        std::iter::from_fn(move || {
            let n = stack.pop()?;
            stack.extend(n.kids.iter().rev());
            Some(n)
        })
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.data.unwrap_or(&[])
    }

    pub fn value(&self) -> i64 {
        int(self.bytes())
    }

    pub fn int(&self, name: &str) -> Option<i64> {
        self.get(name).map(|c| c.bytes()).filter(|b| (1..=8).contains(&b.len())).map(int)
    }

    pub fn float(&self, name: &str) -> f64 {
        self.get(name).map_or(0.0, Node::as_float)
    }

    pub fn as_float(&self) -> f64 {
        self.bytes().try_into().map_or(0.0, |b| f32::from_le_bytes(b) as f64)
    }
}

fn names<'a>(buf: &'a [u8], pos: u64, out: &mut HashMap<i32, &'a str>) -> Res<()> {
    let count = u32_at(buf, pos)? as u64;
    let ids = cut(buf, pos + 4, 2 * count)?;
    let mut p = (pos + 4 + 2 * count) as usize;
    for id in ids.chunks_exact(2) {
        let len = buf[p..].iter().position(|&b| b == 0).ok_or("Namensliste ist unvollständig")?;
        out.insert(u16::from_le_bytes([id[0], id[1]]) as i32, std::str::from_utf8(&buf[p..p + len]).unwrap_or(""));
        p += len + 1;
    }
    Ok(())
}

pub fn parse(buf: &[u8]) -> Res<Node<'_>> {
    if !buf.ends_with(b"\x08\0\0\0\xfd\xff\xff\xff") && !buf.ends_with(b"\x08\0\0\0\xfe\xff\xff\xff") || buf.len() < 16 {
        return Err("Unbekanntes FileDB-Format".into());
    }
    let tail = buf.len() as u64 - 16;
    let tags_at = u32_at(buf, tail)? as u64;
    let mut known = HashMap::from([(1, "None"), (0x8000, "None")]);
    names(buf, tags_at, &mut known)?;
    names(buf, u32_at(buf, tail + 4)? as u64, &mut known)?;
    let node = |name, data| Node { name, kids: Vec::new(), data };
    let (mut stack, mut pos) = (vec![node("root", None)], 0);
    while pos < tags_at {
        let (size, id) = (u32_at(buf, pos)? as u64, u32_at(buf, pos + 4)? as i32);
        pos += 8;
        if id <= 0 {
            if stack.len() == 1 {
                break;
            }
            let done = stack.pop().unwrap();
            stack.last_mut().unwrap().kids.push(done);
        } else {
            let name = known.get(&id).copied().unwrap_or("");
            if id >= 0x8000 {
                stack.last_mut().unwrap().kids.push(node(name, Some(cut(buf, pos, size)?)));
                pos += (size + 7) & !7;
            } else {
                stack.push(node(name, None));
            }
        }
    }
    while stack.len() > 1 {
        let done = stack.pop().unwrap();
        stack.last_mut().unwrap().kids.push(done);
    }
    Ok(stack.pop().unwrap())
}
