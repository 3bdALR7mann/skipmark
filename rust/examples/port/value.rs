//! The numbers, texts and arrays that go to and fro.
#[derive(Clone, Debug)]
pub enum Value {
    Nothing,
    Int(i64),
    Real(f64),
    Text(String),
    /// The letter numpy has for the kind of number, the shape, the bytes.
    Array(u8, Vec<usize>, Vec<u8>),
    List(Vec<Value>),
}

fn take<const N: usize>(from: &mut &[u8]) -> [u8; N] {
    let (head, rest) = from.split_at(N);
    *from = rest;
    head.try_into().unwrap()
}

pub fn read(from: &mut &[u8]) -> Value {
    let size = |from: &mut &[u8]| u32::from_le_bytes(take(from)) as usize;
    match take::<1>(from)[0] {
        b'n' => Value::Nothing,
        b'i' => Value::Int(i64::from_le_bytes(take(from))),
        b'f' => Value::Real(f64::from_le_bytes(take(from))),
        b's' => {
            let n = size(from);
            let (text, rest) = from.split_at(n);
            *from = rest;
            Value::Text(String::from_utf8(text.to_vec()).unwrap())
        }
        b'a' => {
            let kind = take::<1>(from)[0];
            let dims = size(from);
            let shape: Vec<usize> = (0..dims).map(|_| size(from)).collect();
            let n = size(from);
            let (data, rest) = from.split_at(n);
            *from = rest;
            Value::Array(kind, shape, data.to_vec())
        }
        b'l' => {
            let n = size(from);
            Value::List((0..n).map(|_| read(from)).collect())
        }
        other => panic!("unknown value {other}"),
    }
}

pub fn write(value: &Value, to: &mut Vec<u8>) {
    match value {
        Value::Nothing => to.push(b'n'),
        Value::Int(v) => {
            to.push(b'i');
            to.extend(v.to_le_bytes());
        }
        Value::Real(v) => {
            to.push(b'f');
            to.extend(v.to_le_bytes());
        }
        Value::Text(v) => {
            to.push(b's');
            to.extend((v.len() as u32).to_le_bytes());
            to.extend(v.as_bytes());
        }
        Value::Array(kind, shape, data) => {
            to.extend([b'a', *kind]);
            to.extend((shape.len() as u32).to_le_bytes());
            shape.iter().for_each(|&n| to.extend((n as u32).to_le_bytes()));
            to.extend((data.len() as u32).to_le_bytes());
            to.extend(data);
        }
        Value::List(all) => {
            to.push(b'l');
            to.extend((all.len() as u32).to_le_bytes());
            all.iter().for_each(|v| write(v, to));
        }
    }
}

impl Value {
    pub fn int(&self) -> i64 {
        match self {
            Value::Int(v) => *v,
            other => panic!("not a whole number: {other:?}"),
        }
    }
    pub fn real(&self) -> f64 {
        match self {
            Value::Real(v) => *v,
            Value::Int(v) => *v as f64,
            other => panic!("not a number: {other:?}"),
        }
    }
    /// Nothing becomes nothing.
    pub fn some<T>(&self, read: impl Fn(&Value) -> T) -> Option<T> {
        if let Value::Nothing = self { None } else { Some(read(self)) }
    }
    pub fn text(&self) -> &str {
        match self {
            Value::Text(v) => v,
            other => panic!("not text: {other:?}"),
        }
    }
    pub fn list(&self) -> &[Value] {
        match self {
            Value::List(v) => v,
            other => panic!("not a list: {other:?}"),
        }
    }
    pub fn words(&self) -> Vec<u32> {
        match self {
            Value::Array(b'I' | b'L', _, data) => data.as_chunks().0.iter().map(|b| u32::from_le_bytes(*b)).collect(),
            other => panic!("not uint32: {other:?}"),
        }
    }
    pub fn bytes(&self) -> &[u8] {
        match self {
            Value::Array(b'B' | b'?', _, data) => data,
            other => panic!("not bytes: {other:?}"),
        }
    }
    pub fn shape(&self) -> &[usize] {
        match self {
            Value::Array(_, shape, _) => shape,
            other => panic!("not an array: {other:?}"),
        }
    }
    pub fn singles(&self) -> Vec<f32> {
        match self {
            Value::Array(b'f', _, data) => data.as_chunks().0.iter().map(|b| f32::from_le_bytes(*b)).collect(),
            other => panic!("not float32: {other:?}"),
        }
    }
    pub fn doubles(&self) -> Vec<f64> {
        match self {
            Value::Array(b'd', _, data) => data.as_chunks().0.iter().map(|b| f64::from_le_bytes(*b)).collect(),
            other => panic!("not float64: {other:?}"),
        }
    }
}

pub fn singles(shape: &[usize], v: &[f32]) -> Value {
    Value::Array(b'f', shape.to_vec(), v.iter().flat_map(|x| x.to_le_bytes()).collect())
}
pub fn doubles(v: &[f64]) -> Value {
    Value::Array(b'd', vec![v.len()], v.iter().flat_map(|x| x.to_le_bytes()).collect())
}
pub fn bytes(shape: &[usize], v: Vec<u8>) -> Value {
    Value::Array(b'B', shape.to_vec(), v)
}
