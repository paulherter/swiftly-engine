#!/usr/bin/env python3
"""Rebuilds golden-v1.db: a database as the OLDEST migration set (0001 only) leaves it, with a few
rows. Never regenerate it from a newer schema; it is the proof that old files still upgrade."""
import os, sqlite3, sys
here = os.path.dirname(os.path.abspath(__file__))
out = os.path.join(here, "golden-v1.db")
if os.path.exists(out):
    os.remove(out)
c = sqlite3.connect(out)
c.executescript(open(os.path.join(here, "../../migrations/0001_init.sql")).read())
lib = bytes([1]) * 16
c.execute("INSERT INTO library(id,name,kind,roots,created_at,state) VALUES (?,?,?,?,?,?)",
          (lib, "Movies", "movies", '["/media/movies"]', 1, "idle"))
for i in range(1, 6):
    c.execute("""INSERT INTO item(id,library_id,kind,logical_key,content_key,title,sort_title,confidence,added_at,modified_at)
                 VALUES (?,?,?,?,?,?,?,?,?,?)""",
              (bytes([0x10 + i]) * 16, lib, "movie", f"m{i}", f"ck{i}", f"Movie {i}", f"movie {i}", "high", i, i))
for uid, name in ((bytes([0x20]) * 16, "alice"), (bytes([0x21]) * 16, "bob")):
    c.execute("INSERT INTO user(id,name,password_hash,policy,config,created_at) VALUES (?,?,?,?,?,?)",
              (uid, name, "$argon2id$stub", "{}", "{}", 1))
alice = bytes([0x20]) * 16
# alice: 3 played, 2 favourites (one of them also played), one resume point
rows = [("ck1", 1, 0, 0), ("ck2", 1, 1, 0), ("ck3", 1, 0, 0), ("ck4", 0, 1, 90000), ("ck5", 0, 0, 0)]
for key, played, fav, pos in rows:
    c.execute("INSERT INTO user_item_data(user_id,content_key,played,play_count,position_ms,is_favorite,updated_at) VALUES (?,?,?,?,?,?,?)",
              (alice, key, played, played, pos, fav, 5))
c.execute("PRAGMA user_version = 1")
c.commit()
c.execute("PRAGMA journal_mode = DELETE")
c.close()
