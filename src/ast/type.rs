use koopa::ir::Type as koopaType;

#[derive(Debug, Clone, Copy)]
pub enum Type {
    Int,
    Void, // 实际上就是Unit Type, 也就是 rs 的 ()
}

impl From<Type> for koopaType {
    fn from(value: Type) -> Self {
        match value {
            Type::Int => koopaType::get_i32(),
            Type::Void => koopaType::get_unit(),
        }
    }
}

// 这个玩意其实不好... 本来我想为 tuple 实现 From（虽然也不是很好）， 但是孤儿规则了...
pub fn get_arr_type(tp: Type, dims: &[usize]) -> koopaType {
    dims.iter()
        .rev()
        .fold(tp.into(), |tp, len| koopaType::get_array(tp, *len))
}
