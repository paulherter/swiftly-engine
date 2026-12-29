//! What apps keep on the server beside the music: bookmarks (per person) and internet radio
//! stations (administrators keep them for everybody).

use engine_core::radio::StationEdit;
use serde_json::{Map, Value, json};

use crate::map;
use crate::params::{Fail, parse_id};
use crate::{Call, Out, blocking};

/// `getBookmarks`: the person's own, last changed first.
pub(crate) async fn bookmarks(call: &Call) -> Result<Out, Fail> {
    let s = call.s.clone();
    let list = blocking(&call.core, move |c| c.bookmarks(&s)).await?;
    if list.is_empty() {
        return Ok(Out::Data(json!({"bookmarks": {}})));
    }
    let rows: Vec<Value> = list
        .iter()
        .map(|(b, v)| {
            json!({
                "position": b.position_ms,
                "username": call.s.user.name,
                "comment": b.comment,
                "created": map::iso(b.created),
                "changed": map::iso(b.changed),
                "entry": map::song(v),
            })
        })
        .collect();
    Ok(Out::Data(json!({"bookmarks": {"bookmark": rows}})))
}

/// `createBookmark?id=&position=<ms>&comment=`: writes over the one the song has.
pub(crate) async fn create_bookmark(call: &Call) -> Result<Out, Fail> {
    let id = parse_id(call.p.req("id")?)?;
    call.p.req("position")?;
    let position = call
        .p
        .i64("position")?
        .ok_or_else(|| Fail::new(10, "Required parameter is missing: position"))?;
    let comment = call.p.get("comment").unwrap_or("").to_owned();
    let s = call.s.clone();
    blocking(&call.core, move |c| {
        c.set_bookmark(&s, id, position, &comment)
    })
    .await?;
    Ok(Out::Data(json!({})))
}

/// `deleteBookmark?id=<song>`.
pub(crate) async fn delete_bookmark(call: &Call) -> Result<Out, Fail> {
    let id = parse_id(call.p.req("id")?)?;
    let s = call.s.clone();
    blocking(&call.core, move |c| c.delete_bookmark(&s, id)).await?;
    Ok(Out::Data(json!({})))
}

/// `getInternetRadioStations`: for everybody.
pub(crate) async fn stations(call: &Call) -> Result<Out, Fail> {
    let list = blocking(&call.core, |c| c.radio_stations()).await?;
    if list.is_empty() {
        return Ok(Out::Data(json!({"internetRadioStations": {}})));
    }
    let rows: Vec<Value> = list
        .into_iter()
        .map(|r| {
            let mut o = Map::new();
            o.insert("id".into(), json!(r.id.to_string()));
            o.insert("name".into(), json!(r.name));
            o.insert("streamUrl".into(), json!(r.stream_url));
            if let Some(h) = r.home_page_url {
                o.insert("homePageUrl".into(), json!(h));
            }
            Value::Object(o)
        })
        .collect();
    Ok(Out::Data(
        json!({"internetRadioStations": {"internetRadioStation": rows}}),
    ))
}

fn may_edit(call: &Call) -> Result<(), Fail> {
    if call.s.is_admin() {
        return Ok(());
    }
    Err(Fail::new(
        50,
        "Only an administrator may change the radio stations",
    ))
}

fn edit_of(call: &Call) -> Result<StationEdit, Fail> {
    Ok(StationEdit {
        name: call.p.req("name")?.to_owned(),
        stream_url: call.p.req("streamUrl")?.to_owned(),
        home_page_url: call.p.get("homepageUrl").map(str::to_owned),
    })
}

/// `createInternetRadioStation?streamUrl=&name=&homepageUrl=` (administrators).
pub(crate) async fn create_station(call: &Call) -> Result<Out, Fail> {
    may_edit(call)?;
    let (s, edit) = (call.s.clone(), edit_of(call)?);
    blocking(&call.core, move |c| c.add_radio_station(&s, edit)).await?;
    Ok(Out::Data(json!({})))
}

/// `updateInternetRadioStation?id=&streamUrl=&name=&homepageUrl=` (administrators).
pub(crate) async fn update_station(call: &Call) -> Result<Out, Fail> {
    may_edit(call)?;
    let id = parse_id(call.p.req("id")?)?;
    let (s, edit) = (call.s.clone(), edit_of(call)?);
    blocking(&call.core, move |c| c.update_radio_station(&s, id, edit)).await?;
    Ok(Out::Data(json!({})))
}

/// `deleteInternetRadioStation?id=` (administrators).
pub(crate) async fn delete_station(call: &Call) -> Result<Out, Fail> {
    may_edit(call)?;
    let id = parse_id(call.p.req("id")?)?;
    let s = call.s.clone();
    blocking(&call.core, move |c| c.delete_radio_station(&s, id)).await?;
    Ok(Out::Data(json!({})))
}
