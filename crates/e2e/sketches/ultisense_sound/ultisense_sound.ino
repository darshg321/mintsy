// Ultisense: the microphone hears a tone, the speakers play one: 500 Hz on the left, 1200 Hz on the right.
#include <ESP_I2S.h>

const int MIC_CLOCK = 4, MIC_DATA = 5, DAC_BIT_CLOCK = 16, DAC_DATA = 15, DAC_WORD_CLOCK = 14;
// the converter makes its own clock from a bit clock of 1.024 MHz or more, the microphone wants 1.1 MHz: 16 kHz are too slow
const int RATE = 48000, COUNT = 4800;  // 100 ms

I2SClass microphone, speakers;
int16_t heard[COUNT], played[2 * COUNT];

// a task of its own: while the loop waits for the microphone the sound must not stop
void play(void *) {
  while (true) speakers.write((uint8_t *)played, sizeof played);
}

void setup() {
  Serial.begin(115200);
  microphone.setPinsPdmRx(MIC_CLOCK, MIC_DATA);
  Serial.printf("microphone %d\n", microphone.begin(I2S_MODE_PDM_RX, RATE, I2S_DATA_BIT_WIDTH_16BIT, I2S_SLOT_MODE_MONO));
  speakers.setPins(DAC_BIT_CLOCK, DAC_WORD_CLOCK, DAC_DATA);
  Serial.printf("speakers %d\n", speakers.begin(I2S_MODE_STD, RATE, I2S_DATA_BIT_WIDTH_16BIT, I2S_SLOT_MODE_STEREO));
  for (int i = 0; i < COUNT; i++) {
    played[2 * i] = 1000 * sin(2 * PI * 500 * i / RATE);
    played[2 * i + 1] = 1000 * sin(2 * PI * 1200 * i / RATE);
  }
  xTaskCreate(play, "play", 4096, nullptr, 2, nullptr);
}

void loop() {
  size_t count = microphone.readBytes((char *)heard, sizeof heard) / sizeof heard[0];
  if (count < COUNT) return;
  long sum = 0;
  for (int i = 0; i < COUNT; i++) sum += heard[i];
  float middle = float(sum) / COUNT, power = 0;
  int rising = 0;
  for (int i = 0; i < COUNT; i++) {
    float value = heard[i] - middle;
    power += value * value;
    if (i && heard[i - 1] < middle && heard[i] >= middle) rising++;
  }
  // full scale is a sine from -32768 to 32767
  float level = 20 * log10(max(sqrtf(power / COUNT), 0.01f) * sqrtf(2) / 32768);
  Serial.printf("heard %d Hz at %.1f dBFS, middle %.0f\n", rising * 10, level, middle);
}
