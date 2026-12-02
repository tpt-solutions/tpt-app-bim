-- SPDX-License-Identifier: MIT OR Apache-2.0
-- ADR-0017: an issue raised from the 3D view keeps the viewpoint it was raised from: the camera,
-- any section cut and the selected elements. Stored as JSON text. The application validates it
-- on the way in and reads it back with the same parser. The size bound is a backstop.
ALTER TABLE issues
    ADD COLUMN viewpoint TEXT CHECK (viewpoint IS NULL OR char_length(viewpoint) <= 8192);
