-- 0050 (music favourites): the day a favourite was set. Playing never changes it; unfavouriting
-- clears it. "Recently liked" lists and OpenSubsonic `starred` read this date, not `updated_at`
-- (which every play moves). Old favourites start from their last change.
ALTER TABLE user_item_data ADD COLUMN favorited_at INT;
UPDATE user_item_data SET favorited_at = updated_at WHERE is_favorite = 1;
