// Firmware of the demo board: a display with a sensor and a small game, a knob, two buttons, eight lights, a serial line.
// Bare registers of the STM32F405 (reference manual RM0090), no library. The processor sleeps whenever it has nothing to do.
#include <stdint.h>
#include <stdbool.h>

// ---- registers --------------------------------------------------------------------------------------------------------------
#define REG(address) (*(volatile uint32_t *)(address))
#define RCC(offset) REG(0x40023800 + (offset))
#define GPIO(port, offset) REG(0x40020000 + 0x400 * (port) + (offset))
enum { A, B, C };
enum { MODER = 0x00, OTYPER = 0x04, PUPDR = 0x0C, IDR = 0x10, BSRR = 0x18, AFRL = 0x20, AFRH = 0x24 };
#define USART2(offset) REG(0x40004400 + (offset))
#define I2C1(offset) REG(0x40005400 + (offset))
#define ADC1(offset) REG(0x40012000 + (offset))
#define SYSTICK(offset) REG(0xE000E010 + (offset))
#define NVIC_ENABLE(irq) (REG(0xE000E100 + 4 * ((irq) / 32)) = 1u << ((irq) % 32))
enum { I2C1_EV = 31, I2C1_ER = 32, USART2_IRQ = 38 };

static volatile uint32_t now; // milliseconds since the start

// ---- serial line ------------------------------------------------------------------------------------------------------------
static char sent[1024], got[64];
static volatile unsigned sent_in, sent_out, got_length;
static volatile bool got_line;

static void put(char c) {
  if (sent_in - sent_out < sizeof sent) sent[sent_in++ % sizeof sent] = c;
  USART2(0x0C) |= 1 << 7; // TXEIE
}
static void say(const char *text) {
  for (; *text; text++) {
    if (*text == '\n') put('\r');
    put(*text);
  }
}
static char *number(int32_t value, int decimals) { // 2153, 2: "21.53"
  static char text[16];
  char *at = text + sizeof text - 1;
  uint32_t rest = value < 0 ? -value : value;
  *at = 0;
  for (int digit = 0; rest || digit <= decimals; digit++) {
    if (decimals && digit == decimals) *--at = '.';
    *--at = '0' + rest % 10, rest /= 10;
  }
  if (value < 0) *--at = '-';
  return at;
}
void usart2(void) {
  uint32_t state = USART2(0x00);
  if (state & 1 << 5) {
    char c = USART2(0x04);
    if (c == '\r' || c == '\n') got_line |= got_length > 0;
    else if (!got_line && got_length < sizeof got - 1) got[got_length++] = c, got[got_length] = 0, put(c);
  }
  if (state & 1 << 7 && USART2(0x0C) & 1 << 7) {
    if (sent_out != sent_in) USART2(0x04) = sent[sent_out++ % sizeof sent];
    else USART2(0x0C) &= ~(1 << 7);
  }
}

// ---- I2C: one transfer after the other, by interrupts (RM0090, 27.3.3) ------------------------------------------------------
static volatile struct {
  uint8_t address, *read;
  const uint8_t *write;
  unsigned writes, reads, at;
  bool busy, failed;
} bus;

static void transfer(uint8_t address, const uint8_t *write, unsigned writes, uint8_t *read, unsigned reads) {
  while (bus.busy) __asm volatile("wfi");
  while (I2C1(0x00) & 1 << 9) {} // the STOP of the last one has to be out
  bus.address = address, bus.write = write, bus.writes = writes, bus.read = read, bus.reads = reads, bus.at = 0;
  bus.failed = false, bus.busy = true;
  I2C1(0x00) |= 1 << 10;     // ACK
  I2C1(0x04) |= 1 << 9 | 1 << 8; // events and errors
  I2C1(0x00) |= 1 << 8;      // START
}
static bool wait(void) {
  while (bus.busy) __asm volatile("wfi");
  return !bus.failed;
}
void i2c1_event(void) {
  uint32_t state = I2C1(0x14);
  bool reading = bus.at >= bus.writes;
  if (state & 1 << 0) { // start condition sent
    I2C1(0x10) = bus.address << 1 | (reading && bus.reads);
  } else if (state & 1 << 1) { // address sent
    if (reading && bus.reads == 1) I2C1(0x00) &= ~(1u << 10);
    (void)I2C1(0x18);
    if (reading && bus.reads == 1) I2C1(0x00) |= 1 << 9;
    I2C1(0x04) |= 1 << 10; // from here on every byte
  } else if (reading && bus.reads && state & 1 << 6) {
    unsigned at = bus.at - bus.writes;
    if (at + 2 == bus.reads) I2C1(0x00) = (I2C1(0x00) & ~(1u << 10)) | 1 << 9; // the byte after this one is the last
    bus.read[at] = I2C1(0x10), bus.at++;
    if (at + 1 == bus.reads) I2C1(0x04) &= ~(7u << 8), bus.busy = false;
  } else if (!reading && state & 1 << 7) {
    I2C1(0x10) = bus.write[bus.at++];
    if (bus.at == bus.writes) I2C1(0x04) &= ~(1u << 10); // now wait until it is out
  } else if (reading && state & 1 << 2) {
    if (bus.reads && !(state & 1 << 6) && I2C1(0x18) & 1 << 2) {
      I2C1(0x00) |= 1 << 8; // once more, to read
    } else if (!bus.reads) {
      I2C1(0x00) |= 1 << 9; // STOP
      I2C1(0x04) &= ~(7u << 8), bus.busy = false;
    }
  }
}
void i2c1_error(void) { // nobody answers
  I2C1(0x14) = 0, I2C1(0x00) |= 1 << 9, I2C1(0x04) &= ~(7u << 8);
  bus.failed = true, bus.busy = false;
}

// ---- sensor: BMP280 (datasheet 3.11.3 and 8.2) ------------------------------------------------------------------------------
static uint16_t dig[12];
static bool has_sensor;
static int32_t temperature; // hundredths of a degree
static uint32_t pressure;   // Pa
#define SIGNED(value) ((int32_t)(int16_t)(value))

static void sensor_start(void) {
  static const uint8_t calibration = 0x88, on[] = { 0xF4, 0x57 }; // temperature twice, pressure 16 times, always
  transfer(0x76, &calibration, 1, (uint8_t *)dig, sizeof dig);
  has_sensor = wait();
  transfer(0x76, on, 2, 0, 0);
}
static void sensor_read(void) {
  static const uint8_t from = 0xF7;
  uint8_t raw[6];
  transfer(0x76, &from, 1, raw, 6);
  if (!(has_sensor = wait())) return;
  int32_t p = raw[0] << 12 | raw[1] << 4 | raw[2] >> 4, t = raw[3] << 12 | raw[4] << 4 | raw[5] >> 4;
  int32_t a = (((t >> 3) - ((int32_t)dig[0] << 1)) * SIGNED(dig[1])) >> 11;
  int32_t b = (((((t >> 4) - (int32_t)dig[0]) * ((t >> 4) - (int32_t)dig[0])) >> 12) * SIGNED(dig[2])) >> 14;
  temperature = ((a + b) * 5 + 128) >> 8;
  int64_t v1 = (int64_t)(a + b) - 128000, v2 = v1 * v1 * SIGNED(dig[8]);
  v2 += (v1 * SIGNED(dig[7])) << 17, v2 += (int64_t)SIGNED(dig[6]) << 35;
  v1 = ((v1 * v1 * SIGNED(dig[5])) >> 8) + ((v1 * SIGNED(dig[4])) << 12);
  v1 = ((((int64_t)1 << 47) + v1) * dig[3]) >> 33;
  if (!v1) return;
  int64_t q = 1048576 - p;
  q = (((q << 31) - v2) * 3125) / v1;
  v1 = ((int64_t)SIGNED(dig[11]) * (q >> 13) * (q >> 13)) >> 25, v2 = ((int64_t)SIGNED(dig[10]) * q) >> 19;
  pressure = (((q + v1 + v2) >> 8) + ((int64_t)SIGNED(dig[9]) << 4)) >> 8;
}

// ---- display: SSD1306 -------------------------------------------------------------------------------------------------------
static uint8_t drawn[2][1 + 1024]; // one is being drawn while the other is sent
static uint8_t *page = drawn[0] + 1;
static bool has_display;

static const uint8_t font[][5] = { // from ' ' to '~', a byte for each column
  {0,0,0,0,0},{0,0,0x5F,0,0},{0,7,0,7,0},{0x14,0x7F,0x14,0x7F,0x14},{0x24,0x2A,0x7F,0x2A,0x12},{0x23,0x13,8,0x64,0x62},{0x36,0x49,0x55,0x22,0x50},{0,5,3,0,0},
  {0,0x1C,0x22,0x41,0},{0,0x41,0x22,0x1C,0},{0x14,8,0x3E,8,0x14},{8,8,0x3E,8,8},{0,0x50,0x30,0,0},{8,8,8,8,8},{0,0x60,0x60,0,0},{0x20,0x10,8,4,2},
  {0x3E,0x51,0x49,0x45,0x3E},{0,0x42,0x7F,0x40,0},{0x42,0x61,0x51,0x49,0x46},{0x21,0x41,0x45,0x4B,0x31},{0x18,0x14,0x12,0x7F,0x10},{0x27,0x45,0x45,0x45,0x39},{0x3C,0x4A,0x49,0x49,0x30},{1,0x71,9,5,3},
  {0x36,0x49,0x49,0x49,0x36},{6,0x49,0x49,0x29,0x1E},{0,0x36,0x36,0,0},{0,0x56,0x36,0,0},{8,0x14,0x22,0x41,0},{0x14,0x14,0x14,0x14,0x14},{0,0x41,0x22,0x14,8},{2,1,0x51,9,6},
  {0x32,0x49,0x79,0x41,0x3E},{0x7E,0x11,0x11,0x11,0x7E},{0x7F,0x49,0x49,0x49,0x36},{0x3E,0x41,0x41,0x41,0x22},{0x7F,0x41,0x41,0x22,0x1C},{0x7F,0x49,0x49,0x49,0x41},{0x7F,9,9,9,1},{0x3E,0x41,0x49,0x49,0x7A},
  {0x7F,8,8,8,0x7F},{0,0x41,0x7F,0x41,0},{0x20,0x40,0x41,0x3F,1},{0x7F,8,0x14,0x22,0x41},{0x7F,0x40,0x40,0x40,0x40},{0x7F,2,0xC,2,0x7F},{0x7F,4,8,0x10,0x7F},{0x3E,0x41,0x41,0x41,0x3E},
  {0x7F,9,9,9,6},{0x3E,0x41,0x51,0x21,0x5E},{0x7F,9,0x19,0x29,0x46},{0x46,0x49,0x49,0x49,0x31},{1,1,0x7F,1,1},{0x3F,0x40,0x40,0x40,0x3F},{0x1F,0x20,0x40,0x20,0x1F},{0x3F,0x40,0x38,0x40,0x3F},
  {0x63,0x14,8,0x14,0x63},{7,8,0x70,8,7},{0x61,0x51,0x49,0x45,0x43},{0,0x7F,0x41,0x41,0},{2,4,8,0x10,0x20},{0,0x41,0x41,0x7F,0},{4,2,1,2,4},{0x40,0x40,0x40,0x40,0x40},
  {0,1,2,4,0},{0x20,0x54,0x54,0x54,0x78},{0x7F,0x48,0x44,0x44,0x38},{0x38,0x44,0x44,0x44,0x20},{0x38,0x44,0x44,0x48,0x7F},{0x38,0x54,0x54,0x54,0x18},{8,0x7E,9,1,2},{0xC,0x52,0x52,0x52,0x3E},
  {0x7F,8,4,4,0x78},{0,0x44,0x7D,0x40,0},{0x20,0x40,0x44,0x3D,0},{0x7F,0x10,0x28,0x44,0},{0,0x41,0x7F,0x40,0},{0x7C,4,0x18,4,0x78},{0x7C,8,4,4,0x78},{0x38,0x44,0x44,0x44,0x38},
  {0x7C,0x14,0x14,0x14,8},{8,0x14,0x14,0x18,0x7C},{0x7C,8,4,4,8},{0x48,0x54,0x54,0x54,0x20},{4,0x3F,0x44,0x40,0x20},{0x3C,0x40,0x40,0x20,0x7C},{0x1C,0x20,0x40,0x20,0x1C},{0x3C,0x40,0x30,0x40,0x3C},
  {0x44,0x28,0x10,0x28,0x44},{0xC,0x50,0x50,0x50,0x3C},{0x44,0x64,0x54,0x4C,0x44},{0,8,0x36,0x41,0},{0,0,0x7F,0,0},{0,0x41,0x36,8,0},{0x10,8,8,0x10,8},
};

static void dot(int x, int y) {
  if (x >= 0 && x < 128 && y >= 0 && y < 64) page[y / 8 * 128 + x] |= 1 << y % 8;
}
static void box(int x, int y, int wide, int high) {
  for (int i = 0; i < wide; i++) for (int j = 0; j < high; j++) dot(x + i, y + j);
}
static int text(int x, int y, const char *what, int size) {
  for (; *what; what++, x += 6 * size)
    for (int i = 0; i < 5; i++)
      for (int j = 0; j < 8; j++)
        if (font[*what - ' '][i] >> j & 1) box(x + i * size, y + j * size, size, size);
  return x;
}
static void display_start(void) {
  static const uint8_t on[] = { 0, 0xAE, 0xD5, 0x80, 0xA8, 0x3F, 0xD3, 0, 0x40, 0x8D, 0x14, 0x20, 0, 0xA1, 0xC8, 0xDA, 0x12, 0x81, 0xCF, 0xD9, 0xF1, 0xDB, 0x40, 0xA4, 0xA6, 0xAF };
  transfer(0x3C, on, sizeof on, 0, 0);
  has_display = wait();
}
static void display_send(void) {
  static const uint8_t whole[] = { 0, 0x21, 0, 127, 0x22, 0, 7 };
  uint8_t *ready = page - 1;
  if (!has_display) return;
  transfer(0x3C, whole, sizeof whole, 0, 0);
  if (!(has_display = wait())) return;
  ready[0] = 0x40;
  transfer(0x3C, ready, 1025, 0, 0);
  page = (ready == drawn[0] ? drawn[1] : drawn[0]) + 1;
  for (int i = 0; i < 1024; i++) page[i] = 0;
}

// ---- hands ------------------------------------------------------------------------------------------------------------------
static int knob;                    // 0 to 4095
static bool next_pressed, go_pressed; // since the last picture

static void hands_read(void) {
  static uint32_t down_for[2];
  ADC1(0x08) |= 1 << 30; // start: it is done long before the next picture
  knob = ADC1(0x4C) & 0xFFF;
  for (int i = 0; i < 2; i++) {
    bool down = !(GPIO(B, IDR) >> (10 + i) & 1);
    down_for[i] = down ? down_for[i] + 1 : 0;
    if (down_for[i] == 1) *(i ? &go_pressed : &next_pressed) = true; // a picture takes longer than a contact bounces
  }
}
static void lights(unsigned which) { // PC6 to PC9, PB15 to PB12
  uint32_t c = 0, b = 0;
  for (int i = 0; i < 4; i++) c |= (which >> i & 1) << (6 + i), b |= (which >> (4 + i) & 1) << (15 - i);
  GPIO(C, BSRR) = c | (~c & 0x03C0) << 16;
  GPIO(B, BSRR) = b | (~b & 0xF000) << 16;
}

// ---- what the display shows -------------------------------------------------------------------------------------------------
static uint8_t past[128]; // the temperature as it was, for the line at the bottom
static unsigned past_at;

static void weather(void) {
  text(0, 0, "Temperature", 1);
  if (!has_sensor) { text(0, 24, "no sensor", 2); return; }
  int x = text(0, 11, number((temperature + 5) / 10, 1), 3);
  text(x + 2, 11, "C", 1);
  text(0, 40, number(pressure / 10, 1), 1), text(42, 40, "hPa", 1);
  for (int i = 0; i < 128; i++) dot(i, 63 - past[(past_at + i) % 128]);
}

enum { ROWS = 4, COLUMNS = 8 };
static struct { int x, y, dx, dy, score, balls; bool flies; uint8_t wall[ROWS]; } game; // the ball in sixteenths of a dot
static unsigned chance = 7;

static void game_new(void) {
  game.score = 0, game.balls = 3, game.flies = false;
  for (int i = 0; i < ROWS; i++) game.wall[i] = 0xFF;
}
static void game_play(void) {
  int paddle = knob * (128 - 24) / 4095;
  chance = chance * 1103515245 + 12345 + knob;
  if (go_pressed && game.balls == 0) game_new();
  else if (go_pressed && !game.flies) game.flies = true, game.dx = (int)(chance >> 16 & 31) - 16, game.dy = -28;
  if (!game.flies) game.x = (paddle + 12) * 16, game.y = 57 * 16;
  game.x += game.dx * game.flies, game.y += game.dy * game.flies;
  if (game.x < 0) game.x = 0, game.dx = -game.dx;
  if (game.x > 125 * 16) game.x = 125 * 16, game.dx = -game.dx;
  if (game.y < 9 * 16) game.y = 9 * 16, game.dy = -game.dy;
  int x = game.x / 16, y = game.y / 16, row = (y - 12) / 5, column = x / 16;
  if (y >= 12 && row < ROWS && game.wall[row] >> column & 1) {
    game.wall[row] &= ~(1 << column), game.dy = -game.dy, game.score++;
    if (!(game.wall[0] | game.wall[1] | game.wall[2] | game.wall[3])) for (int i = 0; i < ROWS; i++) game.wall[i] = 0xFF;
  }
  if (game.flies && game.dy > 0 && y >= 57) {
    if (x >= paddle - 2 && x <= paddle + 24) game.dy = -game.dy, game.dx = (x - paddle - 11) * 2, game.y = 56 * 16;
    else if (y > 63) game.flies = false, game.balls--;
  }
  text(0, 0, number(game.score, 0), 1);
  if (game.balls) for (int i = 0; i < game.balls; i++) box(120 - 6 * i, 2, 3, 3);
  else text(30, 40, "GO: again", 1);
  for (int i = 0; i < ROWS; i++)
    for (int j = 0; j < COLUMNS; j++)
      if (game.wall[i] >> j & 1) box(j * 16 + 1, 12 + i * 5, 14, 3);
  if (!game.flies && game.balls) text(22, 40, "GO: ball, knob", 1);
  if (game.balls) box(x, y, 3, 3);
  box(paddle, 60, 24, 3);
}

static void about(void) {
  text(0, 0, "boardsim demo", 1);
  text(0, 14, "Real firmware on a", 1), text(0, 23, "simulated board.", 1);
  int x = text(0, 40, "Up for ", 1);
  text(text(x, 40, number(now / 100, 1), 1), 40, " s", 1);
  x = text(0, 52, "Knob ", 1), text(text(x, 52, number(knob * 100 / 4095, 0), 1), 52, " %", 1);
}

static void answer(void) {
  bool is_temp = got[0] == 't', is_help = got[0] == 'h' || got[0] == '?';
  say("\n");
  if (is_temp && has_sensor) say(number(temperature, 2)), say(" C, "), say(number(pressure, 2)), say(" hPa\n");
  else if (is_temp) say("the sensor does not answer\n");
  else if (is_help) say("temp: what the sensor measures\nknob: where the knob stands\nNEXT changes the picture, GO starts the ball\n");
  else if (got[0] == 'k') say(number(knob * 100 / 4095, 0)), say(" %\n");
  else say("no word for \""), say(got), say("\"; help says what there is\n");
  say("> ");
  got_length = 0, got_line = false;
}

// ---- the start --------------------------------------------------------------------------------------------------------------
static void setup(void) {
  // 48 MHz from the crystal of 8 MHz: 8 / 8 * 192 / 4 (RM0090, 7.3.2)
  RCC(0x00) |= 1 << 16;
  while (!(RCC(0x00) & 1 << 17)) {}
  RCC(0x04) = 8 | 192 << 6 | 1 << 16 | 1 << 22 | 4 << 24;
  RCC(0x00) |= 1 << 24;
  while (!(RCC(0x00) & 1 << 25)) {}
  REG(0x40023C00) = 1 | 3 << 8; // one wait state of the flash, prefetch and caches
  RCC(0x08) = 4 << 10 | 2;      // APB1 at 24 MHz
  while ((RCC(0x08) >> 2 & 3) != 2) {}
  RCC(0x30) |= 7;                  // ports A, B and C
  RCC(0x40) |= 1 << 17 | 1 << 21;  // USART2, I2C1
  RCC(0x44) |= 1 << 8;             // ADC1
  (void)RCC(0x44);
  GPIO(A, MODER) |= 2 << 4 | 2 << 6, GPIO(A, AFRL) |= 7 << 8 | 7 << 12; // PA2, PA3: USART2
  GPIO(B, OTYPER) |= 3 << 6, GPIO(B, AFRL) |= 4u << 24 | 4u << 28;      // PB6, PB7: I2C1, open drain
  GPIO(B, MODER) |= 2 << 12 | 2 << 14 | 0x55u << 24;                    // and PB12 to PB15: lights
  GPIO(B, PUPDR) |= 1 << 20 | 1 << 22;                                  // PB10, PB11: buttons to ground
  GPIO(C, MODER) |= 0x55 << 12 | 3 << 10;                               // PC6 to PC9: lights; PC5: knob
  USART2(0x08) = 208, USART2(0x0C) = 1 << 13 | 1 << 5 | 1 << 3 | 1 << 2; // 24 MHz / 115200
  I2C1(0x04) = 24, I2C1(0x1C) = 1 << 15 | 20, I2C1(0x20) = 8, I2C1(0x00) = 1; // 400 kHz: 24 MHz / (3 * 20)
  ADC1(0x0C) = 7 << 15, ADC1(0x34) = 15, ADC1(0x08) = 1;                // channel 15, long sampling
  NVIC_ENABLE(I2C1_EV), NVIC_ENABLE(I2C1_ER), NVIC_ENABLE(USART2_IRQ);
  SYSTICK(0x04) = 48000 - 1, SYSTICK(0x00) = 7;
}

void systick(void) { now++; }

int main(void) {
  static void (*const screens[])(void) = { weather, game_play, about };
  unsigned screen = 0, frames = 0;
  uint32_t due = 0;
  setup();
  say("\nboardsim demo is ready, `help` lists what it understands\n> ");
  sensor_start(), display_start();
  game_new();
  for (;;) {
    while ((int32_t)(now - due) < 0 || bus.busy) {
      if (got_line) answer();
      __asm volatile("wfi");
    }
    due = now + 40; // 25 pictures a second
    hands_read();
    if (next_pressed) screen = (screen + 1) % 3;
    if (frames % 5 == 0) {
      sensor_read();
      int height = (temperature - 1500) / 120; // 15 to 35 degrees are the height of the line
      past[past_at++ % 128] = height < 0 ? 0 : height > 16 ? 16 : height;
    }
    screens[screen]();
    if (screen == 0) lights((2 << knob * 8 / 4096) - 1);
    else if (screen == 1) lights(game.balls ? 0xFF >> (8 - game.score % 9) : frames / 8 % 2 ? 0xAA : 0x55);
    else lights(1 << (frames / 3 % 14 < 8 ? frames / 3 % 14 : 14 - frames / 3 % 14));
    next_pressed = go_pressed = false;
    display_send();
    frames++;
  }
}

extern uint32_t data_from[], data_start[], data_end[], bss_start[], bss_end[], stack_top[];
void start(void) {
  for (uint32_t *from = data_from, *to = data_start; to < data_end;) *to++ = *from++;
  for (uint32_t *at = bss_start; at < bss_end;) *at++ = 0;
  main();
}
void stop(void) { for (;;) __asm volatile("wfi"); }

__attribute__((section(".vectors"), used)) static const void *const vectors[16 + 82] = {
  stack_top, start, stop, stop, stop, stop, stop, [11] = stop, [14] = stop, [15] = systick,
  [16 + I2C1_EV] = i2c1_event, [16 + I2C1_ER] = i2c1_error, [16 + USART2_IRQ] = usart2,
};
