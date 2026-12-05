//! The COM objects a host hands to plugins.

use std::cell::UnsafeCell;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::{Arc, Mutex, PoisonError};

use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use vst3::{Class, ComPtr, ComWrapper, Interface};

use crate::device::Shared;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Answers `queryInterface` on `obj` for `iid`, the way factory functions
/// hand objects out.
unsafe fn hand_out(obj: ComPtr<FUnknown>, iid: *const TUID, out: *mut *mut c_void) -> tresult {
    let ptr = obj.as_ptr();
    unsafe { ((*(*ptr).vtbl).queryInterface)(ptr, iid, out) }
}

fn same(a: &TUID, b: &vst3::com_scrape_types::Guid) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| *x as u8 == *y)
}

/// The host as plugins see it: its name, and the messages and attribute
/// lists their connection points send each other.
pub(crate) struct HostApplication;

impl Class for HostApplication {
    type Interfaces = (IHostApplication,);
}

impl IHostApplicationTrait for HostApplication {
    unsafe fn getName(&self, name: *mut String128) -> tresult {
        if name.is_null() {
            return kInvalidArgument;
        }
        let dst = unsafe { &mut *name };
        let mut n = 0;
        for (d, s) in dst.iter_mut().zip("Peel Studio".encode_utf16()) {
            *d = s as TChar;
            n += 1;
        }
        dst[n] = 0;
        kResultOk
    }

    unsafe fn createInstance(
        &self,
        cid: *mut TUID,
        iid: *mut TUID,
        obj: *mut *mut c_void,
    ) -> tresult {
        if cid.is_null() || obj.is_null() {
            return kInvalidArgument;
        }
        let cid = unsafe { &*cid };
        let made = if same(cid, &IMessage::IID) {
            ComWrapper::new(Message::default()).to_com_ptr::<FUnknown>()
        } else if same(cid, &IAttributeList::IID) {
            ComWrapper::new(AttributeList::default()).to_com_ptr::<FUnknown>()
        } else {
            None
        };
        match made {
            Some(o) => unsafe { hand_out(o, iid, obj) },
            None => {
                unsafe { *obj = std::ptr::null_mut() };
                kNoInterface
            }
        }
    }
}

pub(crate) fn host_context() -> ComPtr<FUnknown> {
    ComWrapper::new(HostApplication)
        .to_com_ptr::<FUnknown>()
        .expect("the host application is an FUnknown")
}

#[derive(Default)]
struct Message {
    id: Mutex<Option<CString>>,
    attributes: Mutex<Option<ComPtr<IAttributeList>>>,
}

impl Class for Message {
    type Interfaces = (IMessage,);
}

impl IMessageTrait for Message {
    unsafe fn getMessageID(&self) -> FIDString {
        lock(&self.id).as_ref().map_or(c"".as_ptr(), |s| s.as_ptr())
    }

    unsafe fn setMessageID(&self, id: FIDString) {
        *lock(&self.id) = (!id.is_null()).then(|| unsafe { CStr::from_ptr(id) }.to_owned());
    }

    unsafe fn getAttributes(&self) -> *mut IAttributeList {
        let mut a = lock(&self.attributes);
        let list = a.get_or_insert_with(|| {
            ComWrapper::new(AttributeList::default())
                .to_com_ptr::<IAttributeList>()
                .expect("an attribute list")
        });
        // Not add-ref'd: the message keeps it.
        list.as_ptr()
    }
}

enum Attr {
    Int(i64),
    Float(f64),
    Text(Vec<TChar>),
    Binary(Vec<u8>),
}

#[derive(Default)]
struct AttributeList {
    values: Mutex<HashMap<CString, Attr>>,
}

impl Class for AttributeList {
    type Interfaces = (IAttributeList,);
}

unsafe fn key(id: *const c_char) -> Option<CString> {
    (!id.is_null()).then(|| unsafe { CStr::from_ptr(id) }.to_owned())
}

impl IAttributeListTrait for AttributeList {
    unsafe fn setInt(&self, id: IAttributeList_::AttrID, value: int64) -> tresult {
        let Some(k) = (unsafe { key(id) }) else {
            return kInvalidArgument;
        };
        lock(&self.values).insert(k, Attr::Int(value));
        kResultOk
    }

    unsafe fn getInt(&self, id: IAttributeList_::AttrID, value: *mut int64) -> tresult {
        let Some(k) = (unsafe { key(id) }) else {
            return kInvalidArgument;
        };
        match lock(&self.values).get(&k) {
            Some(Attr::Int(v)) if !value.is_null() => {
                unsafe { *value = *v };
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setFloat(&self, id: IAttributeList_::AttrID, value: f64) -> tresult {
        let Some(k) = (unsafe { key(id) }) else {
            return kInvalidArgument;
        };
        lock(&self.values).insert(k, Attr::Float(value));
        kResultOk
    }

    unsafe fn getFloat(&self, id: IAttributeList_::AttrID, value: *mut f64) -> tresult {
        let Some(k) = (unsafe { key(id) }) else {
            return kInvalidArgument;
        };
        match lock(&self.values).get(&k) {
            Some(Attr::Float(v)) if !value.is_null() => {
                unsafe { *value = *v };
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn setString(&self, id: IAttributeList_::AttrID, string: *const TChar) -> tresult {
        let Some(k) = (unsafe { key(id) }) else {
            return kInvalidArgument;
        };
        if string.is_null() {
            return kInvalidArgument;
        }
        let mut text = Vec::new();
        let mut i = 0;
        while unsafe { *string.add(i) } != 0 {
            text.push(unsafe { *string.add(i) });
            i += 1;
        }
        lock(&self.values).insert(k, Attr::Text(text));
        kResultOk
    }

    unsafe fn getString(
        &self,
        id: IAttributeList_::AttrID,
        string: *mut TChar,
        size: uint32,
    ) -> tresult {
        let Some(k) = (unsafe { key(id) }) else {
            return kInvalidArgument;
        };
        let values = lock(&self.values);
        let Some(Attr::Text(text)) = values.get(&k) else {
            return kResultFalse;
        };
        let room = size as usize / std::mem::size_of::<TChar>();
        if string.is_null() || room == 0 {
            return kInvalidArgument;
        }
        let n = text.len().min(room - 1);
        for (i, c) in text[..n].iter().enumerate() {
            unsafe { *string.add(i) = *c };
        }
        unsafe { *string.add(n) = 0 };
        kResultOk
    }

    unsafe fn setBinary(
        &self,
        id: IAttributeList_::AttrID,
        data: *const c_void,
        size: uint32,
    ) -> tresult {
        let Some(k) = (unsafe { key(id) }) else {
            return kInvalidArgument;
        };
        let bytes = if data.is_null() || size == 0 {
            Vec::new()
        } else {
            unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size as usize) }.to_vec()
        };
        lock(&self.values).insert(k, Attr::Binary(bytes));
        kResultOk
    }

    unsafe fn getBinary(
        &self,
        id: IAttributeList_::AttrID,
        data: *mut *const c_void,
        size: *mut uint32,
    ) -> tresult {
        let Some(k) = (unsafe { key(id) }) else {
            return kInvalidArgument;
        };
        let values = lock(&self.values);
        match values.get(&k) {
            Some(Attr::Binary(b)) if !data.is_null() && !size.is_null() => {
                // Points into the list, which outlives the message's reader.
                unsafe {
                    *data = b.as_ptr().cast();
                    *size = b.len() as uint32;
                }
                kResultOk
            }
            _ => kResultFalse,
        }
    }
}

/// Receives what the edit controller does to parameters (its own window
/// moving a knob, say) and its restart requests.
pub(crate) struct ComponentHandler {
    pub(crate) shared: Arc<Shared>,
}

impl Class for ComponentHandler {
    type Interfaces = (IComponentHandler,);
}

impl IComponentHandlerTrait for ComponentHandler {
    unsafe fn beginEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn performEdit(&self, id: ParamID, value: ParamValue) -> tresult {
        self.shared.controller_edit(id, value);
        kResultOk
    }

    unsafe fn endEdit(&self, _id: ParamID) -> tresult {
        kResultOk
    }

    unsafe fn restartComponent(&self, flags: int32) -> tresult {
        self.shared.restart(flags);
        kResultOk
    }
}

/// A stream over bytes in memory, for state.
pub(crate) struct MemoryStream {
    data: Mutex<(Vec<u8>, usize)>,
}

impl Class for MemoryStream {
    type Interfaces = (IBStream,);
}

impl MemoryStream {
    pub(crate) fn new(bytes: Vec<u8>) -> ComWrapper<MemoryStream> {
        ComWrapper::new(MemoryStream {
            data: Mutex::new((bytes, 0)),
        })
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        lock(&self.data).0.clone()
    }
}

impl IBStreamTrait for MemoryStream {
    unsafe fn read(&self, buffer: *mut c_void, n: int32, read: *mut int32) -> tresult {
        let mut d = lock(&self.data);
        let (bytes, pos) = &mut *d;
        let n = (n.max(0) as usize).min(bytes.len().saturating_sub(*pos));
        if n > 0 && !buffer.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(bytes[*pos..].as_ptr(), buffer.cast::<u8>(), n)
            };
        }
        *pos += n;
        if !read.is_null() {
            unsafe { *read = n as int32 };
        }
        kResultOk
    }

    unsafe fn write(&self, buffer: *mut c_void, n: int32, wrote: *mut int32) -> tresult {
        if buffer.is_null() || n < 0 {
            return kInvalidArgument;
        }
        let mut d = lock(&self.data);
        let (bytes, pos) = &mut *d;
        let src = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), n as usize) };
        let end = *pos + src.len();
        if bytes.len() < end {
            bytes.resize(end, 0);
        }
        bytes[*pos..end].copy_from_slice(src);
        *pos = end;
        if !wrote.is_null() {
            unsafe { *wrote = n };
        }
        kResultOk
    }

    unsafe fn seek(&self, offset: int64, mode: int32, result: *mut int64) -> tresult {
        let mut d = lock(&self.data);
        let (bytes, pos) = &mut *d;
        let base = match mode as IBStream_::IStreamSeekMode {
            IBStream_::IStreamSeekMode_::kIBSeekSet => 0,
            IBStream_::IStreamSeekMode_::kIBSeekCur => *pos as i64,
            IBStream_::IStreamSeekMode_::kIBSeekEnd => bytes.len() as i64,
            _ => return kInvalidArgument,
        };
        let to = base + offset;
        if to < 0 {
            return kInvalidArgument;
        }
        *pos = to as usize;
        if !result.is_null() {
            unsafe { *result = to };
        }
        kResultOk
    }

    unsafe fn tell(&self, at: *mut int64) -> tresult {
        if at.is_null() {
            return kInvalidArgument;
        }
        unsafe { *at = lock(&self.data).1 as int64 };
        kResultOk
    }
}

/// Points for one parameter in one block. Room is reserved up front; once
/// full, further points replace the last one, so processing never
/// allocates.
pub(crate) struct ParamQueue {
    inner: UnsafeCell<(ParamID, Vec<(int32, ParamValue)>)>,
}

/// Points kept per parameter per block.
const POINTS: usize = 64;

impl Class for ParamQueue {
    type Interfaces = (IParamValueQueue,);
}

impl IParamValueQueueTrait for ParamQueue {
    unsafe fn getParameterId(&self) -> ParamID {
        unsafe { (*self.inner.get()).0 }
    }

    unsafe fn getPointCount(&self) -> int32 {
        unsafe { (*self.inner.get()).1.len() as int32 }
    }

    unsafe fn getPoint(&self, index: int32, offset: *mut int32, value: *mut ParamValue) -> tresult {
        let points = unsafe { &(*self.inner.get()).1 };
        match points.get(index.max(0) as usize) {
            Some(&(o, v)) if index >= 0 && !offset.is_null() && !value.is_null() => {
                unsafe {
                    *offset = o;
                    *value = v;
                }
                kResultOk
            }
            _ => kResultFalse,
        }
    }

    unsafe fn addPoint(&self, offset: int32, value: ParamValue, index: *mut int32) -> tresult {
        let points = unsafe { &mut (*self.inner.get()).1 };
        let at = push_point(points, offset, value);
        if !index.is_null() {
            unsafe { *index = at as int32 };
        }
        kResultOk
    }
}

/// Adds a point in offset order, replacing one at the same offset; when the
/// queue is full the last point gives way. Returns its index.
fn push_point(points: &mut Vec<(int32, ParamValue)>, offset: int32, value: ParamValue) -> usize {
    if let Some(i) = points.iter().position(|p| p.0 == offset) {
        points[i].1 = value;
        return i;
    }
    if points.len() == POINTS {
        points.pop();
    }
    let at = points
        .iter()
        .position(|p| p.0 > offset)
        .unwrap_or(points.len());
    points.insert(at, (offset, value));
    at
}

/// The parameter changes for one block, with a queue reserved for every
/// parameter.
pub(crate) struct ParamChanges {
    queues: Vec<ComWrapper<ParamQueue>>,
    raw: Vec<*mut IParamValueQueue>,
    /// The queues in use this block, in the order first used.
    used: UnsafeCell<Vec<usize>>,
    /// Whether each queue is in `used`, so adding a point stays constant
    /// time however many parameters change.
    in_use: UnsafeCell<Vec<bool>>,
    /// Queue of each parameter, by its index among the parameters.
    index_of: HashMap<ParamID, usize>,
}

impl Class for ParamChanges {
    type Interfaces = (IParameterChanges,);
}

impl ParamChanges {
    pub(crate) fn new(ids: &[ParamID]) -> ComWrapper<ParamChanges> {
        let queues: Vec<_> = ids
            .iter()
            .map(|&id| {
                ComWrapper::new(ParamQueue {
                    inner: UnsafeCell::new((id, Vec::with_capacity(POINTS))),
                })
            })
            .collect();
        let raw = queues
            .iter()
            .map(|q| {
                q.as_com_ref::<IParamValueQueue>()
                    .expect("a queue")
                    .as_ptr()
            })
            .collect();
        ComWrapper::new(ParamChanges {
            queues,
            raw,
            used: UnsafeCell::new(Vec::with_capacity(ids.len())),
            in_use: UnsafeCell::new(vec![false; ids.len()]),
            index_of: ids.iter().enumerate().map(|(i, &id)| (id, i)).collect(),
        })
    }

    /// Adds a point for `id`. Audio thread; never allocates.
    pub(crate) fn add(&self, id: ParamID, offset: i32, value: f64) {
        let Some(&q) = self.index_of.get(&id) else {
            return;
        };
        self.mark(q);
        let points = unsafe { &mut (*self.queues[q].inner.get()).1 };
        push_point(points, offset, value);
    }

    /// Puts queue `q` in use this block.
    fn mark(&self, q: usize) {
        let in_use = unsafe { &mut *self.in_use.get() };
        if !in_use[q] {
            in_use[q] = true;
            unsafe { (*self.used.get()).push(q) };
        }
    }

    /// Empties every queue for the next block.
    pub(crate) fn clear(&self) {
        let used = unsafe { &mut *self.used.get() };
        let in_use = unsafe { &mut *self.in_use.get() };
        for &q in used.iter() {
            unsafe { (*self.queues[q].inner.get()).1.clear() };
            in_use[q] = false;
        }
        used.clear();
    }

    /// The last value of each parameter changed this block.
    pub(crate) fn last_values(&self, mut each: impl FnMut(ParamID, f64)) {
        for &q in unsafe { &*self.used.get() } {
            let (id, points) = unsafe { &*self.queues[q].inner.get() };
            if let Some(&(_, v)) = points.last() {
                each(*id, v);
            }
        }
    }
}

impl IParameterChangesTrait for ParamChanges {
    unsafe fn getParameterCount(&self) -> int32 {
        unsafe { (*self.used.get()).len() as int32 }
    }

    unsafe fn getParameterData(&self, index: int32) -> *mut IParamValueQueue {
        let used = unsafe { &*self.used.get() };
        used.get(index.max(0) as usize)
            .map_or(std::ptr::null_mut(), |&q| self.raw[q])
    }

    unsafe fn addParameterData(
        &self,
        id: *const ParamID,
        index: *mut int32,
    ) -> *mut IParamValueQueue {
        if id.is_null() {
            return std::ptr::null_mut();
        }
        let Some(&q) = self.index_of.get(unsafe { &*id }) else {
            return std::ptr::null_mut();
        };
        self.mark(q);
        let used = unsafe { &*self.used.get() };
        let at = used.iter().position(|&u| u == q).unwrap_or(0);
        if !index.is_null() {
            unsafe { *index = at as int32 };
        }
        self.raw[q]
    }
}

/// Note events for one block, with room reserved up front.
pub(crate) struct EventList {
    events: UnsafeCell<Vec<Event>>,
}

/// Events kept per block; later ones are dropped.
pub(crate) const EVENTS: usize = 2048;

impl Class for EventList {
    type Interfaces = (IEventList,);
}

impl EventList {
    pub(crate) fn new() -> ComWrapper<EventList> {
        ComWrapper::new(EventList {
            events: UnsafeCell::new(Vec::with_capacity(EVENTS)),
        })
    }

    pub(crate) fn push(&self, e: Event) {
        let events = unsafe { &mut *self.events.get() };
        if events.len() < EVENTS {
            events.push(e);
        }
    }

    pub(crate) fn clear(&self) {
        unsafe { (*self.events.get()).clear() };
    }
}

impl IEventListTrait for EventList {
    unsafe fn getEventCount(&self) -> int32 {
        unsafe { (*self.events.get()).len() as int32 }
    }

    unsafe fn getEvent(&self, index: int32, e: *mut Event) -> tresult {
        let events = unsafe { &*self.events.get() };
        match events.get(index.max(0) as usize) {
            Some(ev) if index >= 0 && !e.is_null() => {
                unsafe { *e = *ev };
                kResultOk
            }
            _ => kInvalidArgument,
        }
    }

    unsafe fn addEvent(&self, e: *mut Event) -> tresult {
        if e.is_null() {
            return kInvalidArgument;
        }
        self.push(unsafe { *e });
        kResultOk
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn points_stay_in_order_and_never_grow_past_their_room() {
        let mut p = Vec::with_capacity(POINTS);
        push_point(&mut p, 10, 0.1);
        push_point(&mut p, 0, 0.0);
        push_point(&mut p, 10, 0.2);
        assert_eq!(p, vec![(0, 0.0), (10, 0.2)]);
        for i in 0..200 {
            push_point(&mut p, 20 + i, 0.5);
        }
        assert_eq!(p.len(), POINTS);
        assert_eq!(p.capacity(), POINTS);
        assert!(p.windows(2).all(|w| w[0].0 < w[1].0));
    }
}
