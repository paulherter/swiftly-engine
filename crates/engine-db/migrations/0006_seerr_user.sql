-- M7: which Seerr account belongs to which engine user, per Seerr server (hash of its base URL).
-- One account per server and user; one engine user per Seerr account and server.
CREATE TABLE seerr_user (
    engine_user_id BLOB NOT NULL REFERENCES user(id) ON DELETE CASCADE,
    server_url_hash TEXT NOT NULL,
    seerr_user_id INT NOT NULL,
    created_at INT NOT NULL,
    PRIMARY KEY (engine_user_id, server_url_hash)
) STRICT;
CREATE UNIQUE INDEX seerr_user_target ON seerr_user(server_url_hash, seerr_user_id);
