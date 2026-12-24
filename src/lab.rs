//! What `diskclean-lab` keeps in its memory, so the Pointers view can read it
//! from outside. Everything is made of 8-byte words.

pub const MAGIC: u64 = 0x6469_736b_6c61_6231;
pub const VARS: usize = 6;
/// Blocks remembered after `free`.
pub const FREED: usize = 32;

/// The lab prints the address of this block; all else is found by following
/// the pointers in `vars`.
#[repr(C)]
pub struct Control {
    pub magic: u64,
    pub scene: u64,
    /// Line of `Scene::code` that ran last.
    pub line: u64,
    pub steps: u64,
    /// The scene's variables.
    pub vars: [u64; VARS],
    /// Address and byte size of the last freed blocks not handed out again.
    pub freed: [[u64; 2]; FREED],
}

pub const CONTROL_WORDS: usize = std::mem::size_of::<Control>() / 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Ty {
    Vars,
    ListNode,
    TreeNode,
    Items,
    Buckets,
    Entry,
    User,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Num,
    /// Points at the start of a block.
    Ptr(Ty),
    /// Points at an array; the variable with this index holds its length.
    Array(Ty, usize),
    /// Points somewhere inside a block.
    Inside(Ty),
}

pub type Field = (&'static str, Kind);

/// Fields of a block with a fixed layout; empty for arrays and variables.
pub fn fields(ty: Ty) -> &'static [Field] {
    use Kind::*;
    match ty {
        Ty::ListNode => &[("value", Num), ("next", Ptr(Ty::ListNode))],
        Ty::TreeNode => &[("value", Num), ("left", Ptr(Ty::TreeNode)), ("right", Ptr(Ty::TreeNode))],
        Ty::Entry => &[("key", Num), ("next", Ptr(Ty::Entry))],
        Ty::User => &[("id", Num), ("admin", Num)],
        Ty::Vars | Ty::Items | Ty::Buckets => &[],
    }
}

pub struct Scene {
    pub name: &'static str,
    pub about: &'static str,
    pub vars: &'static [Field],
    /// Indented lines run, the others are headings.
    pub code: &'static [&'static str],
}

pub const SCENES: [Scene; 5] = [
    Scene {
        name: "Linked list",
        about: "Each node holds the address of the next one. Reversing the list moves no node: only the arrows turn around.",
        vars: &[
            ("head", Kind::Ptr(Ty::ListNode)),
            ("prev", Kind::Ptr(Ty::ListNode)),
            ("cur", Kind::Ptr(Ty::ListNode)),
            ("next", Kind::Ptr(Ty::ListNode)),
            ("new", Kind::Ptr(Ty::ListNode)),
        ],
        code: &[
            "push(value)",
            "  new = calloc(node)",
            "  new.value = value",
            "  new.next = head",
            "  head = new",
            "  new = null",
            "reverse()",
            "  cur = head",
            "  next = cur.next",
            "  cur.next = prev",
            "  prev = cur",
            "  cur = next",
            "  head = prev",
            "  prev = null",
            "remove(position)",
            "  cur = head",
            "  prev = cur",
            "  cur = cur.next",
            "  prev.next = cur.next",
            "  free(cur)",
            "  cur = prev = null",
        ],
    },
    Scene {
        name: "Search tree",
        about: "Smaller values hang left, bigger ones right. When one side gets too deep, a rotation fixes it with three pointer writes.",
        vars: &[
            ("root", Kind::Ptr(Ty::TreeNode)),
            ("cur", Kind::Ptr(Ty::TreeNode)),
            ("new", Kind::Ptr(Ty::TreeNode)),
            ("top", Kind::Ptr(Ty::TreeNode)),
            ("up", Kind::Ptr(Ty::TreeNode)),
        ],
        code: &[
            "insert(value)",
            "  new = calloc(node)",
            "  new.value = value",
            "  cur = root",
            "  cur = cur.left or cur.right",
            "  cur.left or cur.right = new",
            "  root = new",
            "  cur = new = null",
            "rotate(top)",
            "  top = node with one side too deep",
            "  up = its child on the deep side",
            "  top.child = up's inner child",
            "  up's inner child = top",
            "  parent of top now points to up",
            "  top = up = null",
            "clear()",
            "  cur = a leaf",
            "  parent of cur = null",
            "  free(cur)",
            "  cur = null",
        ],
    },
    Scene {
        name: "Growing array",
        about: "A full array cannot grow in place: a bigger block is allocated, the items are copied, the old block is freed. A pointer taken before that is left dangling.",
        vars: &[
            ("items", Kind::Array(Ty::Items, 2)),
            ("len", Kind::Num),
            ("cap", Kind::Num),
            ("bigger", Kind::Array(Ty::Items, 4)),
            ("new_cap", Kind::Num),
            ("p", Kind::Inside(Ty::Items)),
        ],
        code: &[
            "new()",
            "  items = calloc(cap = 4)",
            "push(value)",
            "  items[len] = value",
            "  len += 1",
            "main()",
            "  p = &items[1]",
            "grow()",
            "  bigger = calloc(new_cap = cap * 2)",
            "  bigger[i] = items[i]",
            "  free(items)",
            "  items = bigger, cap = new_cap",
            "  bigger = null",
            "drop()",
            "  p = null",
            "  free(items)",
            "  items = null, len = cap = 0",
        ],
    },
    Scene {
        name: "Hash table",
        about: "A key picks its bucket: key % n. Keys that share a bucket form a chain. When it gets crowded, every entry is relinked into a table twice the size.",
        vars: &[
            ("table", Kind::Array(Ty::Buckets, 1)),
            ("n", Kind::Num),
            ("bigger", Kind::Array(Ty::Buckets, 3)),
            ("new_n", Kind::Num),
            ("e", Kind::Ptr(Ty::Entry)),
        ],
        code: &[
            "new()",
            "  table = calloc(n = 4)",
            "insert(key)",
            "  e = calloc(entry)",
            "  e.key = key",
            "  e.next = table[key % n]",
            "  table[key % n] = e",
            "  e = null",
            "grow()",
            "  bigger = calloc(new_n = n * 2)",
            "  e = table[i]",
            "  table[i] = e.next",
            "  e.next = bigger[e.key % new_n]",
            "  bigger[e.key % new_n] = e",
            "  free(table)",
            "  table = bigger, n = new_n",
            "  bigger = e = null",
            "clear()",
            "  e = table[i]",
            "  table[i] = e.next",
            "  free(e)",
            "  free(table), start over",
        ],
    },
    Scene {
        name: "Use after free",
        about: "A real security bug: a copy of a pointer outlives its block. The allocator hands the same address to someone else, and the old pointer now reads their data.",
        vars: &[("me", Kind::Ptr(Ty::User)), ("saved", Kind::Ptr(Ty::User)), ("boss", Kind::Ptr(Ty::User)), ("result", Kind::Num)],
        code: &[
            "login()",
            "  me = calloc(user)",
            "  me.id = 1007",
            "  me.admin = 0",
            "  saved = me",
            "logout()",
            "  free(me)",
            "  me = null   (saved is forgotten)",
            "someone else logs in",
            "  boss = calloc(user)",
            "  boss.id = 1",
            "  boss.admin = 1",
            "the bug",
            "  result = saved.admin",
            "clean up",
            "  saved = null",
            "  free(boss), boss = null, result = 0",
        ],
    },
];
