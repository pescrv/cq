# Map lines for the satellite picture overlay

From [Natural Earth](https://www.naturalearthdata.com/) v5.1.2, 1:50 million scale. Natural Earth
is in the **public domain**: "You may use the maps in any manner"
([terms](https://www.naturalearthdata.com/about/terms-of-use/)). Made with Natural Earth.

| File | Source file (geojson/ in nvkelso/natural-earth-vector, tag v5.1.2) | SHA-256 of the source |
|---|---|---|
| coastline.bin | ne_50m_coastline.geojson | 271f1c4c1908312bac6b29d158ea1356544beafc129f260005300913aa5ea283 |
| borders.bin | ne_50m_admin_0_boundary_lines_land.geojson | 2faac4f6b34386f3d21b6e018cf151f241f00e5c936d44dd17d7d9bfb147fa48 |

Packed with `scripts/make_map_data.py`; coordinates are rounded to 1/180 degree (about 0.6 km).
Borders are Natural Earth's depiction, not a statement by this project.
