//! Слоты в IndexedDB: база `save.app`, хранилище `saves`, ключ — имя слота, значение —
//! объект `{ data: Uint8Array (с заголовком ISAV), modified: секунды }`. Транзакция IndexedDB
//! атомарна сама: оборванная запись не меняет старое значение.

use js_sys::{Array, Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;
use web_sys::{IdbDatabase, IdbRequest, IdbTransactionMode};

use crate::{SaveData, SaveTask, Saves, SlotInfo, decode, encode};

const STORE: &str = "saves";

fn text(value: &JsValue) -> String {
    value.as_string().unwrap_or_else(|| format!("{value:?}"))
}

/// Запрос IndexedDB → Promise: успех — `result`, ошибка — `error`.
fn request_promise(request: &IdbRequest) -> Promise {
    let request = request.clone();
    Promise::new(&mut |resolve, reject| {
        let ok_request = request.clone();
        let on_success = Closure::once_into_js(move || {
            let _ = resolve.call1(
                &JsValue::NULL,
                &ok_request.result().unwrap_or(JsValue::UNDEFINED),
            );
        });
        let fail_request = request.clone();
        let on_error = Closure::once_into_js(move || {
            let error = fail_request
                .error()
                .ok()
                .flatten()
                .map_or(JsValue::from_str("ошибка IndexedDB"), JsValue::from);
            let _ = reject.call1(&JsValue::NULL, &error);
        });
        request.set_onsuccess(Some(on_success.unchecked_ref()));
        request.set_onerror(Some(on_error.unchecked_ref()));
    })
}

async fn open(name: &str) -> Result<IdbDatabase, String> {
    let window = web_sys::window().ok_or("нет window")?;
    let factory = window
        .indexed_db()
        .map_err(|e| text(&e))?
        .ok_or("IndexedDB недоступна (приватный режим?)")?;
    let request = factory.open_with_u32(name, 1).map_err(|e| text(&e))?;
    // Первое открытие — создать хранилище
    let upgrade_request = request.clone();
    let on_upgrade = Closure::once_into_js(move || {
        if let Ok(result) = upgrade_request.result()
            && let Ok(db) = result.dyn_into::<IdbDatabase>()
            && !db.object_store_names().contains(STORE)
        {
            let _ = db.create_object_store(STORE);
        }
    });
    request.set_onupgradeneeded(Some(on_upgrade.unchecked_ref()));
    let db = JsFuture::from(request_promise(&request))
        .await
        .map_err(|e| text(&e))?;
    db.dyn_into::<IdbDatabase>().map_err(|e| text(&e))
}

async fn run(
    name: &str,
    mode: IdbTransactionMode,
    action: impl FnOnce(&web_sys::IdbObjectStore) -> Result<IdbRequest, JsValue>,
) -> Result<JsValue, String> {
    let db = open(name).await?;
    let transaction = db
        .transaction_with_str_and_mode(STORE, mode)
        .map_err(|e| text(&e))?;
    let store = transaction.object_store(STORE).map_err(|e| text(&e))?;
    let request = action(&store).map_err(|e| text(&e))?;
    let result = JsFuture::from(request_promise(&request))
        .await
        .map_err(|e| text(&e));
    db.close();
    result
}

fn now_secs() -> u64 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let secs = (js_sys::Date::now() / 1000.0) as u64;
    secs
}

fn field(object: &JsValue, name: &str) -> JsValue {
    Reflect::get(object, &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED)
}

fn to_save(value: &JsValue) -> Option<SaveData> {
    let data = field(value, "data").dyn_into::<Uint8Array>().ok()?.to_vec();
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let modified = field(value, "modified").as_f64().unwrap_or(0.0) as u64;
    let (version, bytes) = decode(&data).ok()?;
    Some(SaveData {
        version,
        bytes: bytes.to_vec(),
        modified,
    })
}

fn spawn<T: 'static>(task: &SaveTask<T>, work: impl Future<Output = Result<T, String>> + 'static) {
    let task = task.clone();
    wasm_bindgen_futures::spawn_local(async move {
        task.finish(work.await);
    });
}

impl Saves {
    pub(crate) fn backend_write(&self, slot: &str, version: u32, bytes: Vec<u8>) -> SaveTask<()> {
        let task = SaveTask::new();
        let (db, slot) = (self.database.clone(), slot.to_owned());
        spawn(&task, async move {
            let record = Object::new();
            let data = Uint8Array::from(encode(version, &bytes).as_slice());
            #[allow(clippy::cast_precision_loss)]
            let modified = JsValue::from_f64(now_secs() as f64);
            Reflect::set(&record, &"data".into(), &data).map_err(|e| text(&e))?;
            Reflect::set(&record, &"modified".into(), &modified).map_err(|e| text(&e))?;
            run(&db, IdbTransactionMode::Readwrite, |store| {
                store.put_with_key(&record, &JsValue::from_str(&slot))
            })
            .await
            .map(|_| ())
        });
        task
    }

    pub(crate) fn backend_read(&self, slot: &str) -> SaveTask<Option<SaveData>> {
        let task = SaveTask::new();
        let (db, slot) = (self.database.clone(), slot.to_owned());
        spawn(&task, async move {
            let value = run(&db, IdbTransactionMode::Readonly, |store| {
                store.get(&JsValue::from_str(&slot))
            })
            .await?;
            if value.is_undefined() || value.is_null() {
                return Ok(None);
            }
            to_save(&value)
                .map(Some)
                .ok_or_else(|| format!("слот «{slot}» испорчен"))
        });
        task
    }

    pub(crate) fn backend_list(&self) -> SaveTask<Vec<SlotInfo>> {
        let task = SaveTask::new();
        let db = self.database.clone();
        spawn(&task, async move {
            let keys = run(&db, IdbTransactionMode::Readonly, |store| {
                store.get_all_keys()
            })
            .await?;
            let values = run(
                &db,
                IdbTransactionMode::Readonly,
                web_sys::IdbObjectStore::get_all,
            )
            .await?;
            let (keys, values) = (Array::from(&keys), Array::from(&values));
            let mut slots = Vec::new();
            for (key, value) in keys.iter().zip(values.iter()) {
                let (Some(name), Some(save)) = (key.as_string(), to_save(&value)) else {
                    continue;
                };
                slots.push(SlotInfo {
                    name,
                    version: save.version,
                    modified: save.modified,
                    size: save.bytes.len() as u64,
                });
            }
            slots.sort_by(|a, b| {
                b.modified
                    .cmp(&a.modified)
                    .then_with(|| a.name.cmp(&b.name))
            });
            Ok(slots)
        });
        task
    }

    pub(crate) fn backend_delete(&self, slot: &str) -> SaveTask<()> {
        let task = SaveTask::new();
        let (db, slot) = (self.database.clone(), slot.to_owned());
        spawn(&task, async move {
            run(&db, IdbTransactionMode::Readwrite, |store| {
                store.delete(&JsValue::from_str(&slot))
            })
            .await
            .map(|_| ())
        });
        task
    }
}
