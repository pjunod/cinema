// libdovi.a keeps the CM v4.0 extension blocks no parser has a type for.
//
//   test_libdovi_unknown_levels IN.hevc OUT.hevc
//
// IN is a SYNTHETIC CM4+ vector (crates/plurx-core/tests/fixtures/dv-synthetic).
// Every Dolby Vision RPU (UNSPEC62 NAL) must parse without error and write
// back byte for byte, which already fails if one extension block is dropped.
// Each is then converted as the helpers' author_p81 converts (mode 2, mapping
// removed) and written to OUT, an Annex B stream of the converted RPUs in
// input order, for check_unknown_levels.py to judge independently.
#include <libdovi/rpu_parser.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

static void need(int ok, const char *what) {
  if (!ok) {
    fprintf(stderr, "test_libdovi_unknown_levels: %s\n", what);
    exit(1);
  }
}

static uint8_t *read_all(const char *path, size_t *size) {
  FILE *f = fopen(path, "rb");
  need(f != NULL, "open input");
  need(fseek(f, 0, SEEK_END) == 0, "seek input");
  long length = ftell(f);
  need(length > 0 && length < (1L << 26), "bounded input");
  rewind(f);
  uint8_t *bytes = malloc((size_t)length);
  need(bytes != NULL, "allocate input");
  need(fread(bytes, 1, (size_t)length, f) == (size_t)length && fclose(f) == 0,
       "read input");
  *size = (size_t)length;
  return bytes;
}

// The next start code at or after `from`, or `size` if there is none.
static size_t start_code(const uint8_t *b, size_t size, size_t from,
                         size_t *code) {
  for (size_t i = from; i + 3 <= size; i++) {
    if (b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1) {
      *code = 3;
      if (i > from && b[i - 1] == 0) {
        *code = 4;
        return i - 1;
      }
      return i;
    }
  }
  *code = 0;
  return size;
}

int main(int argc, char **argv) {
  need(argc == 3, "usage: test_libdovi_unknown_levels IN.hevc OUT.hevc");
  size_t size = 0;
  uint8_t *stream = read_all(argv[1], &size);
  FILE *out = fopen(argv[2], "wb");
  need(out != NULL, "open output");
  size_t code = 0;
  size_t at = start_code(stream, size, 0, &code);
  int rpus = 0;
  while (at < size) {
    size_t begin = at + code;
    size_t end = start_code(stream, size, begin, &code);
    const uint8_t *nal = stream + begin;
    size_t length = end - begin;
    if (length > 2 && ((nal[0] >> 1) & 0x3f) == 62) {
      DoviRpuOpaque *rpu = dovi_parse_unspec62_nalu(nal, length);
      need(rpu != NULL, "parse returned nothing");
      const char *error = dovi_rpu_get_error(rpu);
      if (error) {
        fprintf(stderr, "RPU %d: %s\n", rpus, error);
        need(0, "parse an RPU with unknown extension levels");
      }
      const DoviData *written = dovi_write_unspec62_nalu(rpu);
      need(written != NULL, "write the parsed RPU");
      if (written->len != length || memcmp(written->data, nal, length) != 0) {
        fprintf(stderr, "RPU %d: %zu bytes in, %zu bytes out\n", rpus, length,
                (size_t)written->len);
        need(0, "an RPU writes back byte for byte");
      }
      dovi_data_free(written);
      need(dovi_convert_rpu_with_mode(rpu, 2) == 0 &&
               dovi_rpu_remove_mapping(rpu) == 0,
           "convert as author_p81 does");
      const DoviData *converted = dovi_write_unspec62_nalu(rpu);
      need(converted != NULL && converted->len > 2, "write the converted RPU");
      static const uint8_t prefix[4] = {0, 0, 0, 1};
      need(fwrite(prefix, 1, 4, out) == 4 &&
               fwrite(converted->data, 1, converted->len, out) ==
                   converted->len,
           "write output");
      dovi_data_free(converted);
      dovi_rpu_free(rpu);
      rpus++;
    }
    at = end;
  }
  need(fclose(out) == 0, "close output");
  free(stream);
  need(rpus > 0, "the input carries RPUs");
  printf("libdovi: %d RPUs parse and write back byte for byte\n", rpus);
  return 0;
}
