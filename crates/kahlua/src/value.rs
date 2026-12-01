macro_rules! references {
    ($($name:ident),+ $(,)?) => {$(
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub struct $name {
            pub(crate) index: u32,
            #[cfg(debug_assertions)]
            pub(crate) generation: u32,
        }

        impl From<crate::heap::Handle> for $name {
            fn from(handle: crate::heap::Handle) -> Self {
                Self {
                    index: handle.index,
                    #[cfg(debug_assertions)]
                    generation: handle.generation,
                }
            }
        }

        impl From<$name> for crate::heap::Handle {
            fn from(reference: $name) -> Self {
                Self {
                    index: reference.index,
                    #[cfg(debug_assertions)]
                    generation: reference.generation,
                }
            }
        }
    )+};
}

references!(StrRef, TableRef, FnRef, CoRef, UdRef, ProtoRef, UpRef);

/// The index of an interned field name. The calling register or prototype
/// roots the lookup key; the table roots each stored key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct FieldKey(pub(crate) u32);

impl From<StrRef> for FieldKey {
    fn from(key: StrRef) -> Self {
        Self(key.index)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Value {
    #[default]
    Nil,
    Bool(bool),
    Number(f64),
    Str(StrRef),
    Table(TableRef),
    Function(FnRef),
    Thread(CoRef),
    Userdata(UdRef),
}

const _: () = assert!(std::mem::size_of::<Value>() == 16);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ValueType {
    Nil,
    Boolean,
    Number,
    String,
    Table,
    Function,
    Thread,
    Userdata,
}

impl Value {
    pub fn is_nil(self) -> bool {
        matches!(self, Self::Nil)
    }

    pub fn truthy(self) -> bool {
        !matches!(self, Self::Nil | Self::Bool(false))
    }

    pub fn kind(self) -> ValueType {
        match self {
            Self::Nil => ValueType::Nil,
            Self::Bool(_) => ValueType::Boolean,
            Self::Number(_) => ValueType::Number,
            Self::Str(_) => ValueType::String,
            Self::Table(_) => ValueType::Table,
            Self::Function(_) => ValueType::Function,
            Self::Thread(_) => ValueType::Thread,
            Self::Userdata(_) => ValueType::Userdata,
        }
    }

    pub fn type_name(self) -> &'static str {
        match self.kind() {
            ValueType::Nil => "nil",
            ValueType::Boolean => "boolean",
            ValueType::Number => "number",
            ValueType::String => "string",
            ValueType::Table => "table",
            ValueType::Function => "function",
            ValueType::Thread => "coroutine",
            ValueType::Userdata => "userdata",
        }
    }
}
