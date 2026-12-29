-- 0028 (requests): the per-user request rights become a bit set with Seerr's numeric values
-- (`perm`). Rows written before this only have the flat flags; they are mapped once here, the
-- same mapping `RequestRights::perm_from_flags` applies when it meets an old row at read time.
-- A flag that is missing counts as its default (`request` on, the rest off). Quota keys stay as
-- they are. Runs again without harm: only rows without `perm` change.
UPDATE setting
SET value = json_set(
        value,
        '$.perm',
        (CASE WHEN COALESCE(json_extract(value, '$.request'), 1) THEN 786464 + 16384 ELSE 0 END)
        | (CASE WHEN COALESCE(json_extract(value, '$.request'), 1) AND COALESCE(json_extract(value, '$.request4k'), 0) THEN 7168 ELSE 0 END)
        | (CASE WHEN COALESCE(json_extract(value, '$.autoApprove'), 0) THEN 896 ELSE 0 END)
        | (CASE WHEN COALESCE(json_extract(value, '$.request'), 1) AND COALESCE(json_extract(value, '$.request4k'), 0) AND COALESCE(json_extract(value, '$.autoApprove'), 0) THEN 229376 ELSE 0 END)
        | (CASE WHEN COALESCE(json_extract(value, '$.manage'), 0) THEN 16400 ELSE 0 END)
        | (CASE WHEN COALESCE(json_extract(value, '$.advanced'), 0) THEN 8192 ELSE 0 END)
    )
WHERE (key = 'requests.rights.default' OR key LIKE 'requests.rights.%')
  AND json_valid(value)
  AND json_type(value) = 'object'
  AND json_extract(value, '$.perm') IS NULL;
