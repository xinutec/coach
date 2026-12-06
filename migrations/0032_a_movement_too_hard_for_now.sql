-- "Can't do one yet" on a calibration card, beside "This hurts". Both are the
-- athlete's word about a movement that the set log cannot hold, so they share a
-- table; the kind says which, since they mean different things to the engine.
ALTER TABLE hurts
  ADD COLUMN kind ENUM('hurts', 'too_hard') NOT NULL DEFAULT 'hurts' AFTER exercise_id;
