| Arm | SDK | Graph | Steady DDR (MiB) | Steady CMX (MiB) | Steady LeonCSS (MiB) | Steady LeonMSS (MiB) | LeonMSS slope (MiB/min) | R² | DDR slope (MiB/min) | Samples | Leak |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| v2-script | v2 | script | 50.184 | 2.495 | 23.140 | 10.168 | 0.0000 | 0.0000 | 0.0000 | 1798 | no |
| v2-control | v2 | control | 50.175 | 2.494 | 22.495 | 7.308 | -0.0000 | 0.0001 | 0.0000 | 1798 | no |
| v2-host_manager | v2 | host_manager | 50.194 | 2.494 | 24.703 | 7.351 | -0.0000 | 0.0017 | 0.0000 | 1798 | no |

- `saving_ddr_v2` = -0.011 MiB (steady DDR v2 script minus v2 host_manager)
- `saving_ddr_v3` = n/a MiB (steady DDR v3 script minus v3 host_manager)
- `trigger_phase2` = false
- `decision` = keep Script; no migration

Formulas:
- steady state: median of rows with 60 <= elapsed_s <= 300
- slope: ordinary least-squares slope of y vs elapsed_s/60 over rows with 60 <= elapsed_s <= 1800
- R²: 1 - SS_res / SS_tot for the same OLS fit
- leak: slope_leon_mss_mib_per_min >= 0.05 and r2_leon_mss >= 0.5
- saving DDR: steady_ddr(script) - steady_ddr(host_manager)
- phase 2 trigger: saving_ddr_v2 >= 4.0 or leak(v2 script)
