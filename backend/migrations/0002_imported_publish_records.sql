-- SPDX-License-Identifier: MPL-2.0
-- License terms: https://www.mozilla.org/MPL/2.0/

ALTER TABLE publish_records
ADD COLUMN is_imported INTEGER NOT NULL DEFAULT 0;

UPDATE publish_records
SET is_imported = 1,
    response_json = json_object(
        'imported', 1,
        'has_photo', json_type(response_json, '$.result.photo') = 'array'
    )
WHERE json_extract(response_json, '$.ok') = 1
  AND json_extract(response_json, '$.result.message_id') = message_id
  AND json_extract(response_json, '$.result.date') IS NULL
  AND json_extract(response_json, '$.result.chat') IS NULL
  AND json_extract(response_json, '$.result.text') IS NULL;
