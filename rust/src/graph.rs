//! The public text model (EAST, a frozen TensorFlow graph) in the form ONNX Runtime reads. Only the part that leads to the text score is
//! taken over, and the weights stay as they are.
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// A field of a protobuf message.
enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    Real(f32),
}

/// The fields of a message with their numbers. It ends at the first one that makes no sense.
struct Fields<'a>(&'a [u8]);

fn varint(b: &mut &[u8]) -> Option<u64> {
    let mut v = 0;
    for shift in (0..64).step_by(7) {
        let (&first, rest) = b.split_first()?;
        *b = rest;
        v |= u64::from(first & 127) << shift;
        if first < 128 {
            return Some(v);
        }
    }
    None
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = b.split_at_checked(n)?;
    *b = rest;
    Some(head)
}

impl<'a> Iterator for Fields<'a> {
    type Item = (u64, Field<'a>);

    fn next(&mut self) -> Option<Self::Item> {
        let key = varint(&mut self.0)?;
        let field = match key & 7 {
            0 => Field::Number(varint(&mut self.0)?),
            1 => Field::Bytes(take(&mut self.0, 8)?),
            2 => {
                let n = usize::try_from(varint(&mut self.0)?).ok()?;
                Field::Bytes(take(&mut self.0, n)?)
            }
            5 => Field::Real(f32::from_le_bytes(take(&mut self.0, 4)?.try_into().ok()?)),
            _ => return None,
        };
        Some((key >> 3, field))
    }
}

fn bytes(message: &[u8], number: u64) -> impl Iterator<Item = &[u8]> {
    Fields(message).filter_map(move |(n, f)| if let (true, Field::Bytes(b)) = (n == number, f) { Some(b) } else { None })
}

fn text(message: &[u8], number: u64) -> Option<&str> {
    std::str::from_utf8(bytes(message, number).next()?).ok()
}

/// Whole numbers, packed or not.
fn numbers(message: &[u8], number: u64) -> Vec<i64> {
    let mut out = Vec::new();
    for (_, field) in Fields(message).filter(|f| f.0 == number) {
        match field {
            Field::Number(v) => out.push(v as i64),
            Field::Bytes(mut b) => {
                while let Some(v) = varint(&mut b) {
                    out.push(v as i64);
                }
            }
            Field::Real(_) => {}
        }
    }
    out
}

/// A protobuf message that is being written.
#[derive(Default)]
struct Message(Vec<u8>);

impl Message {
    fn varint(&mut self, mut v: u64) {
        while v > 127 {
            self.0.push(v as u8 | 128);
            v >>= 7;
        }
        self.0.push(v as u8);
    }

    /// The head of a field with so many bytes, which have to follow.
    fn open(&mut self, field: u64, size: usize) {
        self.varint(field << 3 | 2);
        self.varint(size as u64);
    }

    fn put(&mut self, field: u64, b: &[u8]) {
        self.open(field, b.len());
        self.0.extend_from_slice(b);
    }

    fn number(mut self, field: u64, v: i64) -> Message {
        self.varint(field << 3);
        self.varint(v as u64);
        self
    }

    fn bytes(mut self, field: u64, b: impl AsRef<[u8]>) -> Message {
        self.put(field, b.as_ref());
        self
    }

    fn real(mut self, field: u64, v: f32) -> Message {
        self.varint(field << 3 | 5);
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    fn with(self, field: u64, m: Message) -> Message {
        self.bytes(field, m.0)
    }
}

/// A number of single precision as it is in the file. There are 24 million of them, and most only change their places.
type Real = [u8; 4];

/// Numbers of the graph.
struct Weights<'a> {
    shape: Vec<usize>,
    data: Cow<'a, [Real]>,
}

fn weights(tensor: &[u8]) -> Option<Weights<'_>> {
    let shape: Vec<usize> = bytes(tensor, 2).flat_map(|s| bytes(s, 2)).map(|d| numbers(d, 1).first().map_or(0, |&n| n as usize)).collect();
    let n = shape.iter().product();
    let mut data = match (numbers(tensor, 1).first()?, bytes(tensor, 4).next()) {
        (1, Some(raw)) => Cow::Borrowed(raw.as_chunks().0),
        (1, None) => {
            let one = |(_, f): (u64, Field<'_>)| match f {
                Field::Bytes(b) => b.as_chunks().0.to_vec(),
                Field::Real(v) => vec![v.to_le_bytes()],
                Field::Number(_) => Vec::new(),
            };
            Fields(tensor).filter(|f| f.0 == 5).flat_map(one).collect()
        }
        (3, Some(raw)) => raw.as_chunks().0.iter().map(|&c| (i32::from_le_bytes(c) as f32).to_le_bytes()).collect(),
        (3, None) => numbers(tensor, 7).into_iter().map(|v| (v as f32).to_le_bytes()).collect(),
        _ => return None,
    };
    if data.len() == 1 && n > 1 {
        data = vec![data[0]; n].into();
    }
    (data.len() == n).then_some(Weights { shape, data })
}

/// Height, width, in, out becomes out, in, height, width.
fn turn(from: &[Real], [spots, ins, outs]: [usize; 3], to: &mut [Real]) {
    // As many as the processor fetches at once.
    const LINE: usize = 16;
    for first in (0..outs).step_by(LINE) {
        for i in 0..ins {
            for spot in 0..spots {
                let line = &from[(spot * ins + i) * outs..][..outs];
                for (o, &v) in line.iter().enumerate().skip(first).take(LINE) {
                    to[(o * ins + i) * spots + spot] = v;
                }
            }
        }
    }
}

struct Node<'a> {
    kind: &'a str,
    inputs: Vec<&'a str>,
    /// Its settings, by name.
    settings: HashMap<&'a str, &'a [u8]>,
}

impl Node<'_> {
    fn setting(&self, name: &str) -> &[u8] {
        self.settings.get(name).copied().unwrap_or_default()
    }

    /// Height and width of a list like [1, 2, 2, 1].
    fn two(&self, name: &str) -> Vec<i64> {
        bytes(self.setting(name), 1).flat_map(|l| numbers(l, 3)).skip(1).take(2).collect()
    }
}

struct Graph<'a> {
    nodes: HashMap<&'a str, Node<'a>>,
    done: HashSet<&'a str>,
    /// The whole model. The new graph is written in many parts, which whoever reads it has to join.
    out: Message,
}

/// The field of a model with its graph.
const GRAPH: u64 = 7;

/// Where the scores come from.
const SCORES: &str = "feature_fusion/Conv_7/Sigmoid";

/// A setting of a new node. kind: 1 = a real number, 2 = a whole one, 3 = a word, 7 = whole numbers.
fn setting(name: &str, kind: i64, fill: impl FnOnce(Message) -> Message) -> Message {
    fill(Message::default().bytes(1, name)).number(20, kind)
}

fn whole(name: &str, values: &[i64]) -> Message {
    setting(name, 7, |m| values.iter().fold(m, |m, &v| m.number(8, v)))
}

fn word(name: &str, value: &str) -> Message {
    setting(name, 3, |m| m.bytes(4, value))
}

impl<'a> Graph<'a> {
    /// Nodes that only pass something on are left out.
    fn base(&self, mut name: &'a str) -> Result<&'a str, String> {
        loop {
            name = name.split(':').next().unwrap_or(name);
            let node = self.nodes.get(name).ok_or_else(|| format!("{name} is missing"))?;
            if node.kind != "Identity" {
                return Ok(name);
            }
            name = node.inputs.first().ok_or_else(|| format!("{name} has no input"))?;
        }
    }

    fn constant(&self, name: &'a str) -> Result<Weights<'a>, String> {
        let name = self.base(name)?;
        self.nodes[name]
            .settings
            .get("value")
            .and_then(|v| bytes(v, 8).next())
            .and_then(weights)
            .ok_or_else(|| format!("{name} is not a list of numbers"))
    }

    /// Writes a list of numbers. kind: 1 = single precision, 7 = whole numbers of 64 bits. size: bytes of all of them together, which
    /// `fill` puts in.
    fn list(&mut self, name: &str, shape: &[usize], kind: i64, size: usize, fill: impl FnOnce(&mut [u8])) {
        let mut head = shape.iter().fold(Message::default(), |m, &n| m.number(1, n as i64)).number(2, kind).bytes(8, name);
        head.open(9, size);
        let mut around = Message::default();
        around.open(5, head.0.len() + size);
        self.out.open(GRAPH, around.0.len() + head.0.len() + size);
        self.out.0.extend([around.0, head.0].concat());
        let at = self.out.0.len();
        self.out.0.resize(at + size, 0);
        fill(&mut self.out.0[at..]);
    }

    fn reals(&mut self, name: &str, shape: &[usize], data: &[Real]) {
        self.list(name, shape, 1, size_of_val(data), |to| to.copy_from_slice(data.as_flattened()));
    }

    fn part(&mut self, field: u64, b: &[u8]) {
        let part = Message::default().bytes(field, b);
        self.out.put(GRAPH, &part.0);
    }

    fn node(&mut self, kind: &str, inputs: &[&str], output: &str, settings: Vec<Message>) {
        let m = inputs.iter().fold(Message::default(), |m, i| m.bytes(1, i)).bytes(2, output).bytes(4, kind);
        self.part(1, &settings.into_iter().fold(m, |m, s| m.with(5, s)).0);
    }

    /// Writes this node and everything it needs, and returns the name of its result.
    fn go(&mut self, name: &'a str) -> Result<&'a str, String> {
        let name = self.base(name)?;
        let node = &self.nodes[name];
        let (kind, inputs) = (node.kind, node.inputs.clone());
        if kind == "Placeholder" {
            return Ok("image");
        }
        if self.done.contains(name) {
            return Ok(name);
        }
        let input = |k: usize| inputs.get(k).copied().ok_or_else(|| format!("{name} has too few inputs"));
        let strides = node.two("strides");
        match kind {
            "Pad" => {
                let by: Vec<f32> = self.constant(input(1)?)?.data.iter().map(|&v| f32::from_le_bytes(v)).collect();
                if by.len() != 8 || [by[0], by[1], by[6], by[7]] != [0.0; 4] {
                    return Err(format!("{name} pads in an unknown way"));
                }
                let from = self.go(input(0)?)?;
                let list = format!("{name}/p");
                let by = [0.0, 0.0, by[2], by[4], 0.0, 0.0, by[3], by[5]].map(|v| (v as i64).to_le_bytes());
                self.list(&list, &[8], 7, size_of_val(&by), |to| to.copy_from_slice(by.as_flattened()));
                self.node("Pad", &[from, &list], name, Vec::new());
            }
            "Conv2D" => {
                let same = text(node.setting("padding"), 2) == Some("SAME");
                let w = self.constant(input(1)?)?;
                let &[high, wide, ins, outs] = &w.shape[..] else { return Err(format!("{name} has unknown weights")) };
                if node.two("dilations").iter().any(|&d| d != 1) || strides.len() != 2 || (same && strides != [1, 1]) {
                    return Err(format!("{name} moves in an unknown way"));
                }
                let mut settings = vec![whole("kernel_shape", &[high as i64, wide as i64]), whole("strides", &strides)];
                if same {
                    let k = wide as i64;
                    settings.push(whole("pads", &[(k - 1) / 2, (k - 1) / 2, k / 2, k / 2]));
                }
                let from = self.go(input(0)?)?;
                let list = format!("{name}/w");
                let sizes = [high * wide, ins, outs];
                self.list(&list, &[outs, ins, high, wide], 1, size_of_val(&*w.data), |to| turn(&w.data, sizes, to.as_chunks_mut().0));
                self.node("Conv", &[from, &list], name, settings);
            }
            "FusedBatchNorm" => {
                let epsilon = Fields(node.setting("epsilon")).find_map(|(n, f)| if let (4, Field::Real(v)) = (n, f) { Some(v) } else { None });
                let epsilon = epsilon.ok_or_else(|| format!("{name} has no epsilon"))?;
                let from = self.go(input(0)?)?;
                let lists: Vec<String> = (0..4).map(|k| format!("{name}/{k}")).collect();
                for (k, list) in lists.iter().enumerate() {
                    let w = self.constant(input(k + 1)?)?;
                    self.reals(list, &w.shape, &w.data);
                }
                let settings = vec![setting("epsilon", 1, |m| m.real(2, epsilon))];
                self.node("BatchNormalization", &[from, &lists[0], &lists[1], &lists[2], &lists[3]], name, settings);
            }
            "BiasAdd" => {
                let w = self.constant(input(1)?)?;
                let from = self.go(input(0)?)?;
                let list = format!("{name}/b");
                self.reals(&list, &[1, w.data.len(), 1, 1], &w.data);
                self.node("Add", &[from, &list], name, Vec::new());
            }
            "Relu" | "Sigmoid" => {
                let from = self.go(input(0)?)?;
                self.node(kind, &[from], name, Vec::new());
            }
            "Add" => {
                let (a, b) = (self.go(input(0)?)?, self.go(input(1)?)?);
                self.node("Add", &[a, b], name, Vec::new());
            }
            "ConcatV2" => {
                let parts = inputs[..inputs.len().saturating_sub(1)].iter().map(|&i| self.go(i)).collect::<Result<Vec<_>, _>>()?;
                self.node("Concat", &parts, name, vec![setting("axis", 2, |m| m.number(3, 1))]);
            }
            "MaxPool" => {
                // SAME of TensorFlow on even sizes: the extra row and column are at the end.
                let settings = vec![whole("kernel_shape", &node.two("ksize")), whole("strides", &strides), word("auto_pad", "SAME_UPPER")];
                let from = self.go(input(0)?)?;
                self.node("MaxPool", &[from], name, settings);
            }
            "ResizeBilinear" => {
                let from = self.go(input(0)?)?;
                let list = format!("{name}/s");
                self.reals(&list, &[4], &[1f32, 1.0, 2.0, 2.0].map(f32::to_le_bytes));
                self.node("Resize", &[from, "", &list], name, vec![word("mode", "linear"), word("coordinate_transformation_mode", "asymmetric")]);
            }
            _ => return Err(format!("{name} is a {kind}")),
        }
        self.done.insert(name);
        Ok(name)
    }
}

/// An input or output with four sizes: whole numbers, or names of what can be anything.
fn door(name: &str, sizes: [&str; 4]) -> Vec<u8> {
    let size = |s: &str| s.parse().map_or_else(|_| Message::default().bytes(2, s), |n| Message::default().number(1, n));
    let shape = sizes.iter().fold(Message::default(), |m, s| m.with(1, size(s)));
    let kind = Message::default().with(1, Message::default().number(1, 1).with(2, shape));
    Message::default().bytes(1, name).with(2, kind).0
}

/// model: the file of the frozen graph. Input `image`: n x 3 x h x w, red, green, blue, the mean taken off. Output `text`: n x 1 x h/4 x w/4.
pub fn onnx(model: &[u8]) -> Result<Vec<u8>, String> {
    let mut nodes = HashMap::new();
    for node in bytes(model, 1) {
        let one = Node {
            kind: text(node, 2).unwrap_or_default(),
            inputs: bytes(node, 3).filter_map(|i| std::str::from_utf8(i).ok()).collect(),
            settings: bytes(node, 5).filter_map(|s| Some((text(s, 1)?, bytes(s, 2).next().unwrap_or_default()))).collect(),
        };
        nodes.insert(text(node, 1).unwrap_or_default(), one);
    }
    let rules = Message::default().bytes(1, "").number(2, 17);
    let out = Message(Vec::with_capacity(model.len() + (1 << 16))).number(1, 9).with(8, rules);
    let mut graph = Graph { nodes, done: HashSet::new(), out };
    let last = graph.go(SCORES)?;
    graph.node("Identity", &[last], "text", Vec::new());
    graph.part(2, b"east");
    graph.part(11, &door("image", ["n", "3", "h", "w"]));
    graph.part(12, &door("text", ["n", "1", "mh", "mw"]));
    Ok(graph.out.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_read_as_written() {
        let m = Message::default().number(1, 300).bytes(2, "ab").real(3, 1.5).number(1, 5);
        assert_eq!(numbers(&m.0, 1), [300, 5]);
        assert_eq!(text(&m.0, 2), Some("ab"));
        assert!(Fields(&m.0).any(|(n, f)| n == 3 && matches!(f, Field::Real(v) if v == 1.5)));
        assert_eq!(Fields(&m.0[..4]).count(), 1); // broken off in the middle
        assert_eq!(numbers(&[10, 3, 1, 172, 2], 1), [1, 300]);
    }

    #[test]
    fn numbers_of_a_graph() {
        let shape = || Message::default().with(2, Message::default().number(1, 2)).with(2, Message::default().number(1, 3));
        let tensor = Message::default().number(1, 1).with(2, shape()).real(5, 7.0);
        let one = weights(&tensor.0).expect("one number for all");
        assert_eq!((one.shape, &*one.data), (vec![2, 3], &[7f32.to_le_bytes(); 6][..]));
        assert!(weights(&Message::default().number(1, 1).with(2, shape()).bytes(4, [0; 8]).0).is_none());
        assert_eq!(onnx(&[10, 0]).unwrap_err(), format!("{SCORES} is missing"));
    }

    #[test]
    fn weights_are_turned() {
        let (spots, ins, outs) = (3, 5, 37);
        let from: Vec<Real> = (0..spots * ins * outs).map(|k| (k as u32).to_le_bytes()).collect();
        let mut to = vec![[0; 4]; from.len()];
        turn(&from, [spots, ins, outs], &mut to);
        for (k, v) in to.iter().enumerate() {
            let (o, i, spot) = (k / spots / ins, k / spots % ins, k % spots);
            assert_eq!(u32::from_le_bytes(*v) as usize, (spot * ins + i) * outs + o);
        }
    }
}
