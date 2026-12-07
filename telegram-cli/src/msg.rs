//! TDLib's messages, chats and users as telegram-cli prints them.

use serde_json::{Value, json};

/// A message's content as one line of text: its text or caption, with what it carries in
/// brackets.
pub fn text_of(content: &Value) -> String {
    let caption = |key: &str| content[key]["text"].as_str().unwrap_or("").to_string();
    let with = |tag: String, key: &str| {
        let c = caption(key);
        if c.is_empty() {
            tag
        } else {
            format!("{tag} {c}")
        }
    };
    match content["@type"].as_str().unwrap_or("") {
        "messageText" => caption("text"),
        "messagePhoto" => with("[photo]".into(), "caption"),
        "messageVideo" => with("[video]".into(), "caption"),
        "messageAnimation" => with("[GIF]".into(), "caption"),
        "messageVoiceNote" => with("[voice message]".into(), "caption"),
        "messageVideoNote" => "[video message]".into(),
        "messageDocument" => with(
            format!(
                "[file: {}]",
                content["document"]["file_name"].as_str().unwrap_or("?")
            ),
            "caption",
        ),
        "messageAudio" => with(
            format!(
                "[audio: {}]",
                content["audio"]["title"]
                    .as_str()
                    .filter(|t| !t.is_empty())
                    .or(content["audio"]["file_name"].as_str())
                    .unwrap_or("?")
            ),
            "caption",
        ),
        "messageSticker" => format!(
            "[sticker {}]",
            content["sticker"]["emoji"].as_str().unwrap_or("")
        )
        .replace(" ]", "]"),
        "messageLocation" => "[location]".into(),
        "messageContact" => "[contact]".into(),
        "messagePoll" => format!(
            "[poll: {}]",
            content["poll"]["question"]["text"].as_str().unwrap_or("?")
        ),
        "messageCall" => "[call]".into(),
        t => format!("[{}]", t.strip_prefix("message").unwrap_or(t)),
    }
}

/// A user's name as people see it.
pub fn user_name(user: &Value) -> String {
    let first = user["first_name"].as_str().unwrap_or("");
    let last = user["last_name"].as_str().unwrap_or("");
    let name = format!("{first} {last}").trim().to_string();
    if name.is_empty() {
        user["usernames"]["active_usernames"][0]
            .as_str()
            .map(|u| format!("@{u}"))
            .unwrap_or_else(|| format!("user {}", user["id"]))
    } else {
        name
    }
}

/// private, group, channel or secret; "saved" for the user's own Saved Messages.
pub fn chat_kind(chat: &Value, me: Option<i64>) -> &'static str {
    let t = &chat["type"];
    match t["@type"].as_str().unwrap_or("") {
        "chatTypePrivate" if me.is_some() && t["user_id"].as_i64() == me => "saved",
        "chatTypePrivate" => "private",
        "chatTypeSecret" => "secret",
        "chatTypeSupergroup" if t["is_channel"].as_bool() == Some(true) => "channel",
        _ => "group",
    }
}

/// {id, name, kind} of a chat.
pub fn chat_ref(chat: &Value, me: Option<i64>) -> Value {
    let kind = chat_kind(chat, me);
    let name = if kind == "saved" {
        "Saved Messages".to_string()
    } else {
        chat["title"].as_str().unwrap_or("").to_string()
    };
    json!({"id": chat["id"].as_i64().unwrap_or(0).to_string(), "name": name, "kind": kind})
}

/// Who sent it: a user's id, or a chat's (a channel posting) as "chat:<id>".
pub fn sender(m: &Value) -> Option<(bool, i64)> {
    let s = &m["sender_id"];
    match s["@type"].as_str()? {
        "messageSenderUser" => Some((true, s["user_id"].as_i64()?)),
        "messageSenderChat" => Some((false, s["chat_id"].as_i64()?)),
        _ => None,
    }
}

pub fn iso(date: i64) -> String {
    chrono::DateTime::from_timestamp(date, 0)
        .unwrap_or_default()
        .format("%Y-%m-%dT%H:%M:%S.000Z")
        .to_string()
}

/// A message as telegram-cli prints it: `from` is "me" for the user's own.
pub fn message(m: &Value, from_name: &str) -> Value {
    let from = if m["is_outgoing"].as_bool() == Some(true) {
        "me".to_string()
    } else {
        match sender(m) {
            Some((true, id)) => id.to_string(),
            Some((false, id)) => format!("chat:{id}"),
            None => String::new(),
        }
    };
    let mut v = json!({
        "id": m["id"].as_i64().unwrap_or(0).to_string(),
        "time": iso(m["date"].as_i64().unwrap_or(0)),
        "from": from,
        "fromName": from_name,
        "text": text_of(&m["content"]),
    });
    if m["edit_date"].as_i64().is_some_and(|d| d > 0) {
        v["edited"] = json!(true);
    }
    if let Some(r) = m["reply_to"]["message_id"].as_i64().filter(|&r| r != 0) {
        v["replyTo"] = json!(r.to_string());
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_a_message_carries() {
        let t = |v: Value| text_of(&v);
        assert_eq!(
            t(json!({"@type": "messageText", "text": {"text": "chào"}})),
            "chào"
        );
        assert_eq!(
            t(json!({"@type": "messagePhoto", "caption": {"text": "rau"}})),
            "[photo] rau"
        );
        assert_eq!(
            t(json!({"@type": "messagePhoto", "caption": {"text": ""}})),
            "[photo]"
        );
        assert_eq!(
            t(
                json!({"@type": "messageDocument", "document": {"file_name": "a.pdf"},
                     "caption": {"text": ""}})
            ),
            "[file: a.pdf]"
        );
        assert_eq!(
            t(json!({"@type": "messageSticker", "sticker": {"emoji": "😀"}})),
            "[sticker 😀]"
        );
        assert_eq!(
            t(json!({"@type": "messageSticker", "sticker": {}})),
            "[sticker]"
        );
        assert_eq!(t(json!({"@type": "messageDice"})), "[Dice]");
    }

    #[test]
    fn names_users_and_chats() {
        assert_eq!(
            user_name(&json!({"first_name": "Bình", "last_name": ""})),
            "Bình"
        );
        assert_eq!(
            user_name(&json!({"first_name": "", "usernames": {"active_usernames": ["binh"]}})),
            "@binh"
        );
        let saved =
            json!({"id": 5, "title": "Minh", "type": {"@type": "chatTypePrivate", "user_id": 5}});
        assert_eq!(
            chat_ref(&saved, Some(5)),
            json!({"id": "5", "name": "Saved Messages", "kind": "saved"})
        );
        assert_eq!(chat_ref(&saved, Some(6))["kind"], "private");
        let channel = json!({"id": -100, "title": "News",
                             "type": {"@type": "chatTypeSupergroup", "is_channel": true}});
        assert_eq!(chat_kind(&channel, None), "channel");
        let group = json!({"type": {"@type": "chatTypeBasicGroup"}});
        assert_eq!(chat_kind(&group, None), "group");
    }

    #[test]
    fn prints_a_message() {
        let m = json!({"id": 1048576, "date": 1796613000, "is_outgoing": false, "edit_date": 0,
            "sender_id": {"@type": "messageSenderUser", "user_id": 77},
            "content": {"@type": "messageText", "text": {"text": "deploy xong chưa?"}}});
        assert_eq!(
            message(&m, "Bình"),
            json!({"id": "1048576", "time": "2026-12-07T03:10:00.000Z", "from": "77",
                   "fromName": "Bình", "text": "deploy xong chưa?"})
        );
        let mine = json!({"id": 2, "date": 0, "is_outgoing": true, "edit_date": 5,
            "reply_to": {"@type": "messageReplyToMessage", "message_id": 1048576},
            "sender_id": {"@type": "messageSenderUser", "user_id": 5},
            "content": {"@type": "messageText", "text": {"text": "rồi"}}});
        let v = message(&mine, "Minh");
        assert_eq!(v["from"], "me");
        assert_eq!(v["edited"], true);
        assert_eq!(v["replyTo"], "1048576");
    }
}
