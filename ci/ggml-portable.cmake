# Toolchain de CMake para los workers de IA que se distribuyen (Windows/Linux):
# sin optimizar para la CPU del runner de CI (GGML_NATIVE), que compilaría con AVX-512 y
# haría que los workers se cierren en PCs sin esas instrucciones. Base: AVX2 + FMA + F16C
# (procesadores de 2013 en adelante).
set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
set(GGML_AVX ON CACHE BOOL "" FORCE)
set(GGML_AVX2 ON CACHE BOOL "" FORCE)
set(GGML_FMA ON CACHE BOOL "" FORCE)
set(GGML_F16C ON CACHE BOOL "" FORCE)
set(GGML_AVX512 OFF CACHE BOOL "" FORCE)
